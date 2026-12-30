//! What a host does for itself on a machine that has no window: it keeps the
//! list of its spaces, reads their threads and the models of both CLIs, and
//! answers the command line of `globe-server`.

mod accounts;
use crate::{
    board::Boards,
    connect::{self, Connect},
    host::lock,
    log::Log,
    socket::{HANDSHAKE, next, read, write},
    spaces::Spaces,
};
pub use accounts::Account;
use accounts::account;
use futures_lite::FutureExt;
use globe_engine::{
    accounts::Provider,
    board::{Say, Team},
    engine::{Engine, Space, space_id},
    models::{self, Catalog, Model, State},
};
use rustix::{
    io::Errno,
    net::{RecvFlags, recv},
};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufReader},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// How old the models may be when a client lists them.
const MODELS_OLD: Duration = Duration::from_secs(10 * 60);
/// The same for a CLI that gave none. The person may just have signed in to it.
const MODELS_FAILED: Duration = Duration::from_secs(if cfg!(feature = "test-support") {
    1
} else {
    30
});

const PROVIDERS: [Provider; 2] = [Provider::Claude, Provider::Codex];

/// What the command line asks for.
#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    Status,
    /// How the CLIs are signed in, with what the agents get from this host.
    Accounts,
    /// A folder as [`Path::canonicalize`] gives it.
    Add(PathBuf),
    Remove {
        folder: PathBuf,
        /// The turns that the person agreed to stop.
        confirmed: Vec<(String, usize)>,
    },
    /// Each [`connect::Status`] from now on, until the asker is gone.
    Follow,
    Connect(connect::Ask),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    Status(Status),
    Accounts(Vec<(Provider, Account)>),
    /// Whether that changed anything.
    Done(bool),
    /// So many agents work in the space, which stays.
    Working(Vec<(String, usize)>),
    Failed(String),
    Connect(connect::Status),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    /// The version that runs, which an update may have replaced on disk.
    pub version: String,
    /// Identifies the running executable, even when versions are equal.
    #[serde(default)]
    pub build: Option<String>,
    /// The turns under way.
    pub working: usize,
    pub connect: connect::Status,
}

/// Asks the host of this data folder. An error of [`io::ErrorKind::NotFound`]
/// or [`io::ErrorKind::ConnectionRefused`] means that none runs.
pub fn ask(data: &Path, ask: &Ask) -> io::Result<impl Iterator<Item = Answer> + use<>> {
    request(crate::connect(data)?, &crate::build_id(), ask)
}

/// A server request is a JSON array to distinguish it from an engine
/// command on the same socket. Only a status stream can stay quiet forever.
fn request(
    stream: UnixStream,
    build: &str,
    ask: &Ask,
) -> io::Result<impl Iterator<Item = Answer> + use<>> {
    stream.set_write_timeout(Some(HANDSHAKE))?;
    write(&stream, &(build, ask))?;
    let follow = matches!(ask, Ask::Follow);
    let mut input = BufReader::new(stream);
    Ok(std::iter::from_fn(move || {
        if follow {
            next(&mut input).ok()
        } else {
            read(&mut input, Duration::from_secs(60)).ok()
        }
    }))
}

/// Both CLIs, each asked for up to 10 seconds, at the same time.
pub fn accounts() -> Vec<(Provider, Account)> {
    let asked = PROVIDERS.map(|provider| (provider, thread::spawn(move || account(provider))));
    let told = asked.into_iter().map(|(provider, asked)| {
        let account = asked.join().unwrap_or(Account::Unknown);
        (provider, account)
    });
    told.collect()
}

fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The latest status of Globe Connect, and who hears the next one.
#[derive(Default)]
struct Told {
    last: Option<connect::Status>,
    followers: Vec<async_channel::Sender<connect::Status>>,
}

#[derive(Default)]
struct Reading {
    since: Option<Instant>,
    thread: Option<JoinHandle<()>>,
}

pub(crate) struct Server {
    engine: Engine,
    boards: Weak<Boards>,
    data: PathBuf,
    build: String,
    log: Log,
    /// Held while the list of spaces changes, on disk and in the engine.
    spaces: Mutex<()>,
    told: Mutex<Told>,
    reading: Mutex<Reading>,
    catalog: Arc<Mutex<Catalog>>,
}

impl Server {
    /// Reads what an earlier host saved. Clients may come once it returns.
    pub fn start(
        engine: Engine,
        data: PathBuf,
        build: String,
        log: Log,
        boards: &Arc<Boards>,
    ) -> Arc<Self> {
        let server = Self {
            engine,
            boards: Arc::downgrade(boards),
            data,
            build,
            log,
            spaces: Mutex::default(),
            told: Mutex::default(),
            reading: Mutex::default(),
            catalog: Arc::new(Mutex::new(Catalog::loading())),
        };
        {
            let _spaces = hold(&server.spaces);
            match Spaces::open(&server.data) {
                Ok(spaces) => server.show(&spaces),
                Err(why) => server.log.line(&why),
            }
        }
        server.read_models();
        Arc::new(server)
    }

    /// Hands the engine the spaces, and reads the threads of new ones.
    fn show(&self, spaces: &Spaces) {
        let model = self.model();
        // A project may have been replaced since the owner added its canonical
        // path. Keep the saved entry for removal, but never run through a link.
        let folders: Vec<_> = spaces
            .folders()
            .into_iter()
            .filter(|root| globe_core::workspace_files::open_physical_root(root).is_ok())
            .collect();
        let known = self.engine.spaces();
        let shown = folders.iter().map(|root| space(root, model.clone()));
        self.engine.set_spaces(shown.collect());
        for root in folders {
            if let Some(previous) = known.iter().find(|space| space.root == root) {
                if previous.model != model {
                    self.open_board(&root, &model);
                }
            } else if self.engine.load(&root, model.clone()).is_err() {
                self.log.line("the threads of a space can't be read");
            } else {
                self.open_board(&root, &model);
            }
        }
    }

    /// A server has no window to register the team. Each listed project gets
    /// a supervised main agent and no extra workers or cloud seats.
    fn open_board(&self, root: &Path, model: &Model) {
        let space = space_id(root);
        if !self.engine.service_ready(&space) {
            self.log.line("some saved threads of a space can't be read");
            return;
        }
        let mut team = Team::default();
        team.main.model = model.clone();
        if let Some(boards) = self.boards.upgrade()
            && boards.say(Say::Team { space, team }).is_some()
        {
            self.log
                .line("the board service was too busy to open a project");
        }
    }

    /// What a new thread starts with: Claude Code, unless only Codex answers.
    fn model(&self) -> Model {
        let catalog = hold(&self.catalog);
        let state = |provider| {
            let mut groups = catalog.groups().iter();
            groups.find(|g| g.provider == provider).map(|g| g.state)
        };
        let codex = state(Provider::Claude).is_none()
            || (matches!(state(Provider::Claude), Some(State::Failed(_)))
                && state(Provider::Codex) == Some(State::Ready));
        Model {
            provider: if codex {
                Provider::Codex
            } else {
                Provider::Claude
            },
            ..Model::default()
        }
    }

    /// Called again and again by the host. Reads the models anew if a client
    /// asked and they are old.
    pub fn look(&self) {
        if self.engine.models_read() {
            self.refresh();
        }
        let answered = |thread: &mut JoinHandle<()>| thread.is_finished();
        if hold(&self.reading).thread.take_if(answered).is_some() {
            // It can be another CLI that answers now.
            let _spaces = hold(&self.spaces);
            let (model, mut spaces) = (self.model(), self.engine.spaces());
            for space in &mut spaces {
                if space.model != model {
                    space.model = model.clone();
                    self.open_board(&space.root, &model);
                }
            }
            self.engine.set_spaces(spaces);
        }
    }

    fn refresh(&self) {
        let failed = |group: &models::Group| matches!(group.state, State::Failed(_));
        let failed = hold(&self.catalog).groups().iter().any(failed);
        let old = if failed { MODELS_FAILED } else { MODELS_OLD };
        let since = hold(&self.reading).since;
        if since.is_none_or(|since| since.elapsed() >= old) {
            self.read_models();
        }
    }

    /// Asks both CLIs on threads of their own. The lists from before stay until
    /// they answer.
    fn read_models(&self) {
        let mut reading = hold(&self.reading);
        if reading.thread.is_some() {
            return;
        }
        reading.since = Some(Instant::now());
        let (engine, catalog) = (self.engine.clone(), self.catalog.clone());
        let read = move || {
            let (engine, catalog) = (&engine, &catalog);
            thread::scope(|scope| {
                for provider in PROVIDERS {
                    scope.spawn(move || read_models(provider, engine, catalog));
                }
            });
        };
        let thread = thread::Builder::new().name("models".into()).spawn(read);
        reading.thread = thread.ok();
    }

    /// Keeps the newest status, and passes it on.
    pub fn tell(&self, status: &connect::Status) {
        let mut told = hold(&self.told);
        told.last = Some(status.clone());
        told.followers
            .retain(|follower| follower.try_send(status.clone()).is_ok());
    }

    /// A replacement binary can inspect the running build before asking it
    /// to drain. Only this build can change projects or manage membership.
    pub fn serve(&self, stream: UnixStream, connect: &Connect) {
        let mut input = BufReader::new(stream);
        let Ok((build, ask)) = read::<(String, Ask)>(&mut input, HANDSHAKE) else {
            return;
        };
        let stream = input.get_ref();
        if !input.buffer().is_empty() || stream.set_write_timeout(Some(HANDSHAKE)).is_err() {
            return;
        }
        if build != self.build {
            if matches!(ask, Ask::Status) {
                let _ = write(stream, &self.status(connect::Status::default()));
            }
            return;
        }
        self.answer(ask, connect, stream, &mut |answer| {
            write(stream, &answer).is_ok()
        });
    }

    fn status(&self, connect: connect::Status) -> Answer {
        Answer::Status(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            build: Some(self.build.clone()),
            working: self.engine.working(),
            connect,
        })
    }

    /// Carries out one ask. `tell` says whether the asker still listens.
    pub fn answer(
        &self,
        ask: Ask,
        connect: &Connect,
        stream: &UnixStream,
        tell: &mut dyn FnMut(Answer) -> bool,
    ) {
        let answer = match ask {
            Ask::Status => {
                let state = hold(&self.told).last.clone().unwrap_or_default();
                self.status(state)
            }
            // Whoever looks may have signed in just now.
            Ask::Accounts => {
                self.refresh();
                Answer::Accounts(accounts())
            }
            Ask::Add(folder) => self.change(|spaces| spaces.add(&folder)),
            Ask::Remove { folder, confirmed } => self.remove(&folder, &confirmed),
            Ask::Connect(ask) => {
                connect.ask(ask);
                Answer::Done(true)
            }
            Ask::Follow => return self.follow(|| follows(stream), tell),
        };
        tell(answer);
    }

    fn follow(&self, stays: impl Fn() -> bool, tell: &mut dyn FnMut(Answer) -> bool) {
        let (sender, statuses) = async_channel::bounded(64);
        {
            let mut told = hold(&self.told);
            if let Some(status) = &told.last {
                let _ = sender.try_send(status.clone());
            }
            told.followers.push(sender);
        }
        async_io::block_on(async {
            while stays() {
                let next = async { statuses.recv().await.ok() };
                let check = async {
                    async_io::Timer::after(Duration::from_millis(250)).await;
                    None
                };
                if let Some(status) = next.or(check).await
                    && !tell(Answer::Connect(status))
                {
                    break;
                }
                if statuses.is_closed() && statuses.is_empty() {
                    break;
                }
            }
        });
        statuses.close();
        hold(&self.told).followers.retain(|one| !one.is_closed());
    }

    fn change(&self, change: impl FnOnce(&mut Spaces) -> Result<bool, String>) -> Answer {
        let _spaces = hold(&self.spaces);
        self.change_locked(change)
    }

    fn change_locked(&self, change: impl FnOnce(&mut Spaces) -> Result<bool, String>) -> Answer {
        let changed = Spaces::open(&self.data).and_then(|mut spaces| {
            let changed = change(&mut spaces)?;
            self.show(&spaces);
            Ok(changed)
        });
        changed.map_or_else(Answer::Failed, Answer::Done)
    }

    /// Takes a space off the list and closes its threads, which stay saved.
    fn remove(&self, folder: &Path, confirmed: &[(String, usize)]) -> Answer {
        let _spaces = hold(&self.spaces);
        self.engine.with_project_threads(folder, |threads| {
            let working = threads.iter().filter_map(|handle| {
                handle.read(|thread| {
                    if !thread.busy() {
                        return None;
                    }
                    let turns = thread.record().session.turns();
                    let running = turns.iter().rposition(|turn| {
                        matches!(turn.state, globe_core::session::TurnState::Running { .. })
                    });
                    Some((handle.id().to_owned(), running.unwrap_or(turns.len())))
                })
            });
            let working: Vec<_> = working.collect();
            if working.iter().any(|turn| !confirmed.contains(turn)) {
                return Answer::Working(working);
            }
            let answer = self.change_locked(|spaces| spaces.remove(folder));
            if matches!(answer, Answer::Done(true)) {
                for thread in threads {
                    thread.close();
                }
            }
            answer
        })
    }
}

/// A command sends no more data after its greeting. EOF means the terminal left.
fn follows(stream: &UnixStream) -> bool {
    matches!(
        recv(stream, &mut [0], RecvFlags::PEEK | RecvFlags::DONTWAIT),
        Err(Errno::AGAIN | Errno::INTR)
    )
}

/// Puts what one CLI offers into the catalog, as it says it.
fn read_models(provider: Provider, engine: &Engine, catalog: &Mutex<Catalog>) {
    let accept = |loaded| {
        // Held while the engine takes it, so that the two CLIs keep their order.
        let mut catalog = hold(catalog);
        catalog.accept(provider, loaded);
        engine.set_models(catalog.clone());
    };
    globe_core::login_shell::wait();
    if provider.program().is_none() {
        accept(Err("Not installed on this server."));
        return;
    }
    let (own, known) = {
        let catalog = hold(catalog);
        let groups = catalog.groups().iter();
        let groups = groups.filter(|group| group.provider == provider);
        let known = groups.flat_map(|group| group.entries.clone()).collect();
        (catalog.own(), known)
    };
    let (publish, lists) = async_channel::unbounded();
    let asked = thread::spawn(move || models::load(provider, own, known, &publish));
    while let Ok(answer) = lists.recv_blocking() {
        // What is used of a plan has no screen here.
        if let models::Answer::Models(groups) = answer {
            accept(Ok(groups));
        }
    }
    if let Ok(Err(reason)) = asked.join() {
        accept(Err(reason));
    }
}

/// A space as other devices show it. Its look comes from its folder, so that it
/// is the same after each start.
fn space(root: &Path, model: Model) -> Space {
    /// The darker tones of the pairs that a new space in the window gets.
    const COLORS: [(u32, u32); 6] = [
        (0x99_53_49, 0x54_44_95),
        (0x23_67_61, 0x2a_50_86),
        (0x8c_40_5f, 0x35_37_46),
        (0x45_69_47, 0x23_67_61),
        (0x54_44_95, 0x8c_40_5f),
        (0x89_61_36, 0x99_53_49),
    ];
    let name = root.file_name().unwrap_or(root.as_os_str());
    let name = name.to_string_lossy().replace(char::is_control, " ");
    let words = name.split(|c: char| !c.is_alphanumeric());
    let letters = words.filter_map(|word| word.chars().next());
    let symbol: String = letters.flat_map(char::to_uppercase).take(2).collect();
    let bytes = root.as_os_str().as_encoded_bytes();
    let sum = bytes.iter().fold(0_usize, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(usize::from(*byte))
    });
    Space {
        root: root.to_owned(),
        symbol: if symbol.is_empty() {
            "✦".into()
        } else {
            symbol
        },
        colors: COLORS.get(sum % COLORS.len()).copied().unwrap_or_default(),
        name,
        model,
        instructions: None,
    }
}

/// Changes the list of spaces while no host runs. Fails if one does.
pub fn change_spaces(
    data: &Path,
    change: impl FnOnce(&mut Spaces) -> Result<bool, String>,
) -> io::Result<Result<bool, String>> {
    let _lock = lock(data, "lock", false)?;
    Ok(Spaces::open(data).and_then(|mut spaces| change(&mut spaces)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::sync::mpsc;

    fn idle_server() -> Server {
        Server {
            engine: Engine::new(None),
            boards: Weak::new(),
            data: PathBuf::new(),
            build: "test".into(),
            log: Log(PathBuf::new()),
            spaces: Mutex::default(),
            told: Mutex::default(),
            reading: Mutex::default(),
            catalog: Arc::new(Mutex::new(Catalog::loading())),
        }
    }

    fn offline(server: &Server, data: &Path) -> Connect {
        Connect::start(
            server.engine.clone(),
            connect::Setup {
                folder: data.into(),
                kind: globe_connect::list::Kind::Server,
                name: "Test server".into(),
                relay: None,
                connections: Default::default(),
                boards: None,
                alerts: None,
            },
            |_| {},
        )
    }

    #[test]
    fn a_replacement_can_read_status_after_the_old_host_closes_the_socket() {
        let root = tempfile::tempdir().unwrap();
        let server = idle_server();
        let connect = offline(&server, root.path());
        let (client, host) = UnixStream::pair().unwrap();
        let mut replies = request(client, "replacement", &Ask::Status).unwrap();
        // The host can reply and close before the command starts reading.
        server.serve(host, &connect);
        let answer = replies.next();
        connect.shutdown();
        server.engine.shutdown();
        assert!(matches!(answer, Some(Answer::Status(s))
            if s.build.as_deref() == Some("test") && s.working == 0));
    }

    #[test]
    fn a_replacement_can_check_the_build_but_cannot_join_or_change_projects() {
        let root = tempfile::tempdir().unwrap();
        let mut server = idle_server();
        server.data = root.path().into();
        let connect = offline(&server, root.path());
        server.tell(&connect::Status {
            state: connect::State::SigningIn {
                link: "https://sign-in.example/".into(),
            },
            ..connect::Status::default()
        });
        let ask = |build: &str, command: Ask| {
            let (client, host) = UnixStream::pair().unwrap();
            thread::scope(|scope| {
                scope.spawn(|| server.serve(host, &connect));
                request(client, build, &command).unwrap().next()
            })
        };
        assert!(matches!(ask("test", Ask::Status), Some(Answer::Status(s))
            if matches!(s.connect.state, connect::State::SigningIn { .. })));
        assert!(matches!(ask("older", Ask::Status), Some(Answer::Status(s))
            if s.build.as_deref() == Some("test") && s.connect == connect::Status::default()));
        assert!(ask("older", Ask::Follow).is_none());
        assert!(ask("older", Ask::Connect(connect::Ask::SignIn)).is_none());
        assert!(ask("older", Ask::Add(root.path().into())).is_none());
        assert!(!root.path().join("spaces.json").exists());
        connect.shutdown();
        server.engine.shutdown();
    }

    #[test]
    fn the_first_follow_answer_is_the_actual_connect_status() {
        let server = idle_server();
        let (send, answers) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                server.follow(|| true, &mut |answer| {
                    send.send(answer).unwrap();
                    false
                });
            });
            let early = answers.recv_timeout(Duration::from_millis(100));
            server.tell(&connect::Status {
                state: connect::State::Waiting,
                ..connect::Status::default()
            });
            let first =
                early.unwrap_or_else(|_| answers.recv_timeout(Duration::from_secs(5)).unwrap());
            assert!(
                matches!(first, Answer::Connect(status) if status.state == connect::State::Waiting)
            );
        });
    }
    #[test]
    fn a_follower_that_disconnects_while_connect_is_quiet_lets_go() {
        let server = Arc::new(idle_server());
        server.tell(&connect::Status::default());
        let kept = server.clone();
        let root = tempfile::tempdir().unwrap();
        let connect = offline(&server, root.path());
        let (client, host) = UnixStream::pair().unwrap();
        let (done, ended) = mpsc::channel();
        let follower = thread::spawn(move || {
            kept.serve(host, &connect);
            done.send(()).unwrap();
            connect.shutdown();
        });
        let mut answers = request(client, "test", &Ask::Follow).unwrap();
        assert!(matches!(answers.next(), Some(Answer::Connect(_))));
        drop(answers);
        let left = ended.recv_timeout(Duration::from_secs(2));
        let followers = hold(&server.told).followers.len();
        // Let the old implementation exit even if its worker is still waiting.
        server.tell(&connect::Status::default());
        follower.join().unwrap();
        assert!(left.is_ok(), "the disconnected follower is still waiting");
        assert_eq!(followers, 0);
    }
    #[test]
    fn removing_a_project_asks_again_when_another_agent_has_started() {
        use globe_engine::{archive::Worker, history::Record, thread::Action};

        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let program = folder.join("agent");
        globe_testing::script(&program, "#!/bin/sh\nexec cat >/dev/null\n");
        let mut server = idle_server();
        server.data = folder.join("data");
        std::fs::create_dir(&server.data).unwrap();
        server.engine = Engine::new(Some(Worker::start(server.data.clone())));
        server.engine.use_program(program);
        let project = folder.join("project");
        std::fs::create_dir(&project).unwrap();
        assert!(matches!(
            server.change(|spaces| spaces.add(&project)),
            Answer::Done(true)
        ));
        let start = || {
            let thread = server
                .engine
                .adopt(Record::new(project.clone()), Model::default());
            thread.desk(Action::Submit("Go".into())).unwrap();
            assert!(thread.read(|thread| thread.busy()));
        };

        let working = |confirmed: &[_]| match server.remove(&project, confirmed) {
            Answer::Working(turns) => turns,
            _ => Vec::new(),
        };
        start();
        let first = working(&[]);
        assert_eq!(first.len(), 1);
        start();
        let both = working(&first);
        assert_eq!(both.len(), 2);
        assert_eq!(server.engine.spaces().len(), 1);
        assert!(matches!(server.remove(&project, &both), Answer::Done(true)));
        assert_eq!(server.engine.working(), 0);
        assert!(server.engine.spaces().is_empty());
        server.engine.shutdown();
    }
}
