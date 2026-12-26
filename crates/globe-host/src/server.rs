//! What a host does for itself on a machine that has no window: it keeps the
//! list of its spaces, reads their threads and the models of both CLIs, and
//! answers the command line of `globe-server`.

use crate::{
    connect::{self, Connect},
    lock,
    log::Log,
    spaces::Spaces,
};
use futures_lite::FutureExt;
use globe_engine::{
    accounts::{Account, Provider, account},
    engine::{self, Engine, Space},
    models::{self, Catalog, Model, State},
};
use rustix::{
    io::Errno,
    net::{RecvFlags, recv},
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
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
    let stream = crate::connect(data)?;
    let answers = engine::command(stream, serde_json::to_value(ask)?);
    let answers = answers.map_err(|error| io::Error::other(format!("{error:?}")))?;
    Ok(answers.map_while(|answer| serde_json::from_value(answer).ok()))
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
    pub fn start(engine: Engine, data: PathBuf, build: String, log: Log) -> Arc<Self> {
        let server = Self {
            engine,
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
        let folders = spaces.folders();
        let known = self.engine.spaces();
        let shown = folders.iter().map(|root| space(root, model.clone()));
        self.engine.set_spaces(shown.collect());
        for root in folders {
            if known.iter().any(|space| space.root == root) {
                continue;
            }
            match self.engine.load(&root, model.clone()) {
                Ok(0) => {}
                Ok(count) => self.log.line(&format!("{count} threads can't be read")),
                Err(_) => self.log.line("the threads of a space can't be read"),
            }
        }
    }

    /// What a new thread starts with: Claude Code, unless only Codex answers.
    fn model(&self) -> Model {
        let catalog = hold(&self.catalog);
        let state = |provider| {
            let mut groups = catalog.groups().iter();
            groups.find(|g| g.provider == provider).map(|g| g.state)
        };
        let codex = matches!(state(Provider::Claude), Some(State::Failed(_)))
            && state(Provider::Codex) == Some(State::Ready);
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
                space.model = model.clone();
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

    /// Carries out one ask. `tell` says whether the asker still listens.
    pub fn answer(
        &self,
        ask: Ask,
        connect: &Connect,
        stream: &UnixStream,
        tell: &mut dyn FnMut(Answer) -> bool,
    ) {
        let answer = match ask {
            Ask::Status => Answer::Status(Status {
                version: env!("CARGO_PKG_VERSION").into(),
                build: Some(self.build.clone()),
                working: self.engine.working(),
                connect: hold(&self.told).last.clone().unwrap_or_default(),
            }),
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
        let (sender, statuses) = async_channel::unbounded();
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
    if provider.program().is_none() {
        accept(Err(models::NOT_ON_SERVER));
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
    let _lock = lock(data)?;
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
            data: PathBuf::new(),
            build: "test".into(),
            log: Log(PathBuf::new()),
            spaces: Mutex::default(),
            told: Mutex::default(),
            reading: Mutex::default(),
            catalog: Arc::new(Mutex::new(Catalog::loading())),
        }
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
        let engine = Engine::new(None);
        let kept = server.clone();
        engine.on_command(move |_, stream, tell| {
            kept.follow(|| follows(stream), &mut |answer| {
                tell(serde_json::to_value(answer).unwrap())
            });
        });
        let (client, host) = UnixStream::pair().unwrap();
        let (done, ended) = mpsc::channel();
        let follower = thread::spawn(move || done.send(engine.serve(host, "test")).unwrap());
        let mut answers =
            engine::command(client, serde_json::to_value(Ask::Follow).unwrap()).unwrap();
        assert!(answers.next().is_some());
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
