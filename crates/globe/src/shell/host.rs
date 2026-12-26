//! The window's side of `globe host`: it starts one when none answers, links to
//! it, and comes back when it dies.

use super::{Shell, startup::Crash, unread};
use crate::{press::Fixed, ui::button};
use async_channel::Sender;
use globe_engine::engine::{Auth, Carrier, Engine, Greeted, Left, LinkError, Space, greet};
use gpui::{prelude::*, *};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

/// The host's deaths in [`RECENT`] after which the window stops starting one.
const DEATHS: usize = 3;
const RECENT: Duration = Duration::from_secs(60);
/// The longest the window tries to reach a host before it says it can't.
const REACH: Duration = Duration::from_secs(30);

/// Where the host of this window is.
pub(crate) struct At {
    pub data: PathBuf,
    /// Only a host of the same build is linked to.
    pub build: String,
    /// This program, which is started as the host when none answers.
    pub program: Option<PathBuf>,
}

/// This window's claim on its data folder, held while it runs.
pub(crate) struct Claim {
    file: fs::File,
    /// The last window of this folder ended without closing.
    pub unclean: bool,
}

impl Claim {
    /// `None` when a window of this folder is open already.
    pub fn take(data: &Path) -> io::Result<Option<Self>> {
        fs::create_dir_all(data)?;
        #[allow(clippy::disallowed_methods)] // Holds one word, and only the owner reads it.
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .append(true)
            .mode(0o600)
            .open(data.join("window.lock"))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
        let unclean = file.metadata().is_ok_and(|file| file.len() > 0);
        // A full disk costs only the word of how this window ended.
        let _ = file.set_len(0);
        let _ = file.write_all(b"open");
        Ok(Some(Self { file, unclean }))
    }

    /// The window is closing as it should.
    pub fn closed(&self) {
        let _ = self.file.set_len(0);
    }
}

/// What the window says about its host.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Says {
    Nothing,
    /// A host of another build finishes its turns before this one's starts.
    Updating,
    /// This window is the old one: the program it starts is a newer build.
    Outdated,
    /// No host stays up, and the window has stopped trying.
    Gone,
    /// Turns went on while no window was open.
    Kept(usize),
}

/// Opens a connection to another computer.
pub(super) type Dial = Box<dyn FnMut() -> Carrier + Send>;
/// What an [`Engine::far`] needs to get there.
type Way = (Auth, Dial, PathBuf);
#[cfg(test)]
type Road = Box<dyn Fn(&str) -> Way>;

pub(super) struct Host {
    at: Option<At>,
    /// Stands in for the host's way to other computers.
    #[cfg(test)]
    pub road: Option<Road>,
    pub claim: Option<Claim>,
    pub says: Says,
    deaths: Vec<Instant>,
    /// Waits for the thread that reaches the host.
    reaching: Option<Task<()>>,
    /// Set as the window closes and the agents go on. Any other way to quit, such
    /// as the one in the Dock, stops them.
    pub keep: bool,
    /// The agents that were at work when the host was reached, until the copies
    /// show it.
    pub working: usize,
    /// The hosts this window has linked to, one after another.
    links: usize,
}

enum Step {
    Updating,
    Outdated,
    Greeted(Greeted),
    Failed,
}

/// Starts a host if none answers, and greets it. Runs on a thread of its own,
/// since a host can take seconds to read every space.
fn reach(at: At, spaces: Vec<Space>, tell: Sender<Step>) {
    let _ = fs::create_dir_all(&at.data);
    let mut started: Option<Instant> = None;
    let mut retiring = false;
    let deadline = Instant::now() + REACH;
    while !tell.is_closed() {
        match globe_host::connect(&at.data) {
            Ok(stream) => match greet(stream, &at.build, spaces.clone()) {
                Ok(greeted) => {
                    let _ = tell.try_send(Step::Greeted(greeted));
                    return;
                }
                // No host answered before this program was started as one, so
                // the program is what changed.
                Err(LinkError::Build { .. }) if started.is_some() => {
                    let _ = tell.try_send(Step::Outdated);
                    return;
                }
                Err(LinkError::Build { .. }) if !retiring => {
                    retiring = true;
                    let _ = tell.try_send(Step::Updating);
                    if let Ok(stream) = globe_host::connect(&at.data) {
                        let _ = globe_engine::engine::end(stream, false);
                    }
                }
                // A window that just crashed may still be held. The claim on
                // the folder says that no other window is open.
                Err(_) => {}
            },
            Err(_) => {
                if let Some(program) = &at.program
                    && started.is_none_or(|at| at.elapsed() > Duration::from_secs(1))
                {
                    let _ = globe_host::spawn(program, &at.data);
                    started = Some(Instant::now());
                }
            }
        }
        // An old host's turns can take as long as they like.
        if !retiring && Instant::now() > deadline {
            let _ = tell.try_send(Step::Failed);
            return;
        }
        thread::sleep(Duration::from_millis(if retiring { 250 } else { 20 }));
    }
}

/// The question at Quit and what it explains, if there is something to ask.
/// `phone` and `connect` are the ways in that are on.
pub(super) fn question(
    working: bool,
    phone: bool,
    connect: Option<bool>,
) -> Option<(&'static str, &'static str)> {
    let title = match (working, phone, connect) {
        (false, false, Some(false)) => return None,
        (true, ..) => "Agents are still working",
        (_, true, Some(true)) => "Phone access and Globe Connect are on",
        (_, true, Some(false)) => "Phone access is on",
        (_, false, Some(true)) => "Globe Connect is on",
        (_, _, None) => "Globe is still checking the host",
    };
    let detail = match connect {
        Some(true) => {
            "Stopping ends every agent, and none of your devices can reach this computer. \
             Otherwise only this window closes, and the work goes on while this computer is awake."
        }
        Some(false) if phone => {
            "Stopping ends every agent and phone access. Otherwise only this window closes, and \
             the work goes on while this computer is awake."
        }
        Some(false) => {
            "Stopping ends every agent. You can close only this window to keep the work going \
             while this computer is awake."
        }
        None => {
            "Stopping ends every agent and disconnects any devices using this computer. \
             Close just the window to keep the host running."
        }
    };
    Some((title, detail))
}

impl Host {
    pub fn new(at: Option<At>, claim: Option<Claim>) -> Self {
        Self {
            at,
            #[cfg(test)]
            road: None,
            claim,
            says: Says::Nothing,
            deaths: Vec::new(),
            reaching: None,
            keep: false,
            working: 0,
            links: 0,
        }
    }

    /// Whether the agents run in another process.
    pub fn apart(&self) -> bool {
        self.at.is_some()
    }

    /// Lets a test act as a host that this window is linked to.
    #[cfg(test)]
    pub fn pretend(&mut self) {
        self.at = Some(At {
            data: "/nowhere".into(),
            build: String::new(),
            program: None,
        });
    }

    /// The way to another computer, and the folder for what isn't sent there.
    pub fn other(&self, device: &str) -> Option<Way> {
        #[cfg(test)]
        if let Some(road) = &self.road {
            return Some(road(device));
        }
        let at = self.at.as_ref()?;
        // It names a folder. The ids of Globe Connect are never anything else.
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        if device.is_empty() || !device.chars().all(plain) {
            return None;
        }
        let dial = globe_host::dial(at.data.clone(), at.build.clone(), device.into());
        let folder = at.data.join("elsewhere").join(device);
        Some((Auth::Channel, Box::new(dial), folder))
    }

    /// Ends the link as the window goes.
    pub fn leave(&mut self, engine: &Engine) {
        self.reaching = None;
        let how = match self.keep {
            true => Left::Bye,
            false => Left::End { now: true },
        };
        // Also on a connection of its own, which works before the link is up.
        if !self.keep
            && let Some(at) = &self.at
            && let Ok(stream) = globe_host::connect(&at.data)
        {
            let _ = globe_engine::engine::end(stream, true);
        }
        engine.leave(how);
        if let Some(claim) = &self.claim {
            claim.closed();
        }
    }
}

impl Shell {
    /// Reaches the host in the background, and links to it once it answers.
    pub(super) fn link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = &self.host.at else {
            return;
        };
        let at = At {
            data: at.data.clone(),
            build: at.build.clone(),
            program: at.program.clone(),
        };
        let spaces = self.engine.spaces();
        let (tell, heard) = async_channel::unbounded();
        thread::spawn(move || reach(at, spaces, tell));
        self.host.reaching = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(step) = heard.recv().await {
                let told = this.update_in(cx, |shell, window, cx| {
                    shell.host.says = match step {
                        Step::Updating => Says::Updating,
                        Step::Outdated => Says::Outdated,
                        Step::Failed => Says::Gone,
                        Step::Greeted(greeted) => shell.linked(greeted, window, cx),
                    };
                    cx.notify();
                });
                if told.is_err() {
                    break;
                }
            }
        }));
    }

    fn linked(&mut self, greeted: Greeted, window: &mut Window, cx: &mut Context<Self>) -> Says {
        let (working, crashed) = (greeted.working(), greeted.crashed());
        let first = self.host.links == 0;
        self.host.links += 1;
        self.host.working = working;
        if self.engine.link(greeted).is_err() {
            self.lost(window, cx);
            return self.host.says;
        }
        if crashed {
            let before = self.crashed.take();
            let window = before.as_ref().is_some_and(|crash| crash.window);
            let last = before.and_then(|crash| crash.thread);
            self.crashed = Some(Crash::new(window, true, last, self.preferences.as_deref()));
        }
        self.phone.read(cx).report_again();
        self.connect.read(cx).report_again();
        self.share_notify();
        self.say_name(None);
        for space in &self.spaces[..self.own_spaces()] {
            space.board.update(cx, |board, _| board.link());
        }
        // Those read before there was a link couldn't be settled yet, and the
        // one on screen couldn't look at its project.
        self.settle_every_idle(cx);
        for chat in self.spaces.iter().flat_map(|space| &space.threads) {
            chat.update(cx, |chat, cx| chat.link_made(cx));
        }
        self.mark_read(window, cx);
        match working {
            0 => Says::Nothing,
            working if first => Says::Kept(working),
            _ => Says::Nothing,
        }
    }

    /// The link is gone. Starts a new host at once, unless they keep dying.
    pub(super) fn lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.host.working = 0;
        self.phone.update(cx, |phone, cx| phone.forget(cx));
        for chat in self.spaces.iter().flat_map(|space| &space.threads) {
            chat.update(cx, |chat, cx| chat.link_lost(window, cx));
        }
        let now = Instant::now();
        self.host.deaths.retain(|at| now - *at < RECENT);
        self.host.deaths.push(now);
        if self.host.deaths.len() >= DEATHS {
            self.host.says = Says::Gone;
        } else {
            self.host.says = Says::Nothing;
            self.link(window, cx);
        }
        cx.notify();
    }

    fn try_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.host.deaths.clear();
        self.host.says = Says::Nothing;
        self.link(window, cx);
        cx.notify();
    }

    /// Ends the turns of the host that this build replaces.
    fn stop_old(&mut self, _: &mut Context<Self>) {
        let Some(at) = &self.host.at else {
            return;
        };
        let data = at.data.clone();
        thread::spawn(move || {
            if let Ok(stream) = globe_host::connect(&data) {
                let _ = globe_engine::engine::end(stream, true);
            }
        });
    }

    /// The note in the sidebar, and what can be done about it.
    pub(super) fn host_note(&self, cx: &Context<Self>) -> Option<Div> {
        let (text, action): (String, Option<(&'static str, &'static str)>) = match self.host.says {
            Says::Nothing => return None,
            Says::Updating => (
                "Globe was updated. Running turns finish first, then it restarts its engine. \
                 What waits for your answer or runs in the background is stopped."
                    .into(),
                Some(("stop-old-host", "Stop them now")),
            ),
            Says::Outdated => (
                "Globe was updated. Quit and open it again to go on.".into(),
                Some(("quit-old-window", "Quit")),
            ),
            Says::Gone => (
                "Globe’s engine keeps stopping.".into(),
                Some(("try-host", "Try again")),
            ),
            Says::Kept(1) => ("1 agent kept working while Globe was closed.".into(), None),
            Says::Kept(count) => (
                format!("{count} agents kept working while Globe was closed."),
                None,
            ),
        };
        let says = self.host.says;
        // The others stay in sight until they are over.
        let seen = matches!(says, Says::Kept(_)).then(|| {
            unread::close("seen-kept", cx, |shell, _| {
                shell.host.says = Says::Nothing;
            })
        });
        let action = action.map(|(name, label)| {
            button(name, label)
                .small()
                .acts_on(Fixed)
                .on_click(cx.listener(move |shell, _, window, cx| match says {
                    Says::Updating => shell.stop_old(cx),
                    Says::Gone => shell.try_again(window, cx),
                    _ => cx.quit(),
                }))
        });
        Some(unread::note("host-note", text, seen, action))
    }
}

/// The tests of `elsewhere.rs`. They are here because they make their own hosts
/// and link to them, so `scripts/check.sh` leaves them out of its second run,
/// where every engine that a test makes is that of a window.
#[cfg(test)]
#[path = "elsewhere/tests.rs"]
pub(super) mod elsewhere;

#[cfg(test)]
pub(super) mod tests {
    use super::{At, Says, Step, question, reach};
    use crate::{
        chat::Chat,
        shell::{Panel, Quit, Shell, Startup, StopAndQuit},
        spaces::{Project, Settings},
        theme::Theme,
    };
    use globe_core::session::{Command, Event, Outcome};
    use globe_engine::{
        archive::Worker,
        engine::{Engine, Left},
        history::{History, Record},
        thread::Action,
    };
    use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
    use std::{
        net::Shutdown,
        os::unix::net::{UnixListener, UnixStream},
        sync::{Arc, Mutex, mpsc},
        thread,
        time::{Duration, Instant},
    };

    /// A host in this process, on a real socket, with a fake CLI that never
    /// finishes a turn.
    pub(in crate::shell) struct Served {
        dir: tempfile::TempDir,
        pub engine: Engine,
        /// How each link ended.
        left: mpsc::Receiver<Left>,
        links: Arc<Mutex<Vec<UnixStream>>>,
    }

    impl Served {
        pub fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("project");
            std::fs::create_dir(&root).unwrap();
            let project = Project {
                root: root.canonicalize().unwrap(),
                theme: Theme::for_space(0),
                profile: Default::default(),
                last_thread: None,
                groups: Default::default(),
                used_ms: 0,
                seen: 0,
                instructions: None,
                drafts: Default::default(),
            };
            Settings {
                projects: vec![project],
                ..Default::default()
            }
            .save(&dir.path().join("spaces.json"))
            .unwrap();
            let agent = dir.path().join("agent");
            // Its output stays open. One that closes it counts as ended a second later.
            globe_testing::script(&agent, "#!/bin/sh\nwhile read -r line; do :; done\n");
            let engine = Engine::new(Some(Worker::start(dir.path().to_owned())));
            engine.use_program(agent);
            let listener =
                UnixListener::bind(globe_host::socket_path(dir.path()).unwrap()).unwrap();
            let (tell, left) = mpsc::channel();
            let links = Arc::new(Mutex::new(Vec::new()));
            let (serving, held) = (engine.clone(), links.clone());
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    held.lock().unwrap().push(stream.try_clone().unwrap());
                    let (engine, tell) = (serving.clone(), tell.clone());
                    let held = stream.try_clone().unwrap();
                    thread::spawn(move || {
                        if let Ok(how) = engine.serve(stream, "test") {
                            let _ = tell.send(how);
                        }
                        // A host closes what it has served, whoever holds a copy.
                        let _ = held.shutdown(Shutdown::Both);
                    });
                }
            });
            Self {
                dir,
                engine,
                left,
                links,
            }
        }

        pub fn open<'a>(
            &self,
            cx: &'a mut TestAppContext,
        ) -> (Entity<Shell>, &'a mut VisualTestContext) {
            let (shell, view) = self.launch(cx, "test");
            until(view, |cx| {
                let current = |shell: &Shell| shell.host.links == 1 && shell.engine.caught_up();
                self.engine.has_window() && cx.read(|cx| current(shell.read(cx)))
            });
            (shell, view)
        }

        /// Opens a window of the build named, whether or not it can link.
        fn launch<'a>(
            &self,
            cx: &'a mut TestAppContext,
            build: &str,
        ) -> (Entity<Shell>, &'a mut VisualTestContext) {
            cx.executor().allow_parking();
            cx.update(crate::initialize);
            let host = At {
                data: self.dir.path().to_owned(),
                build: build.into(),
                program: None,
            };
            let preferences = self.dir.path().join("spaces.json");
            let startup = Startup::linked(Some(preferences), host, None);
            let mut shell = None;
            let (_, view) = cx.add_window_view(|window, cx| {
                let made = cx.new(|cx| Shell::new(startup, window, cx));
                shell = Some(made.clone());
                gpui_component::Root::new(made, window, cx)
            });
            (shell.unwrap(), view)
        }

        /// Cuts the link, as a host that dies does.
        fn cut(&self) {
            for link in self.links.lock().unwrap().drain(..) {
                let _ = link.shutdown(Shutdown::Both);
            }
        }

        fn left(&self) -> Left {
            self.left.recv_timeout(Duration::from_secs(20)).unwrap()
        }
    }

    impl Drop for Served {
        fn drop(&mut self) {
            self.engine.shutdown();
        }
    }

    #[track_caller]
    pub(in crate::shell) fn until(
        cx: &mut VisualTestContext,
        mut done: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            assert!(Instant::now() < deadline, "not done after 20 s");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sends a prompt from the window, and waits until both sides see the turn.
    fn work(served: &Served, shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        let thread = cx.read(|cx| {
            let shell = shell.read(cx);
            let space = &shell.spaces[0];
            let id = space.threads[space.selected].read(cx).id().to_owned();
            shell.engine.thread(&id).unwrap()
        });
        thread.desk(Action::Submit("Go".into())).unwrap();
        until(cx, |cx| {
            let seen = cx.read(|cx| shell.read(cx).engine.working());
            seen == 1 && served.engine.working() == 1
        });
    }

    /// Presses the button that closes the window.
    fn stays(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| shell.update(cx, |shell, cx| shell.stays_open(window, cx)))
    }

    fn close(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.shutdown(cx)));
    }

    fn asks(cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        cx.debug_bounds("question").is_some()
    }

    /// Presses an answer, once the question has been there long enough to read.
    fn answer(cx: &mut VisualTestContext, name: &'static str) {
        assert!(asks(cx), "no question");
        cx.executor().advance_clock(Duration::from_millis(600));
        let at = cx.debug_bounds(name).expect("the answer").center();
        cx.simulate_click(at, Modifiers::default());
        assert!(!asks(cx));
    }

    #[gpui::test]
    fn quitting_with_nothing_running_asks_nothing_and_ends_the_host(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        let status = globe_host::connect::Status::default();
        let report = globe_host::Said::Connect(status);
        served
            .engine
            .tell_window_of_host(serde_json::to_value(report).unwrap());
        until(cx, |cx| {
            cx.read(|cx| shell.read(cx).connect.read(cx).is_on() == Some(false))
        });
        cx.dispatch_action(Quit);
        assert!(!asks(cx));
        close(&shell, cx);
        assert_eq!(served.left(), Left::End { now: true });
    }

    #[gpui::test]
    fn quitting_before_the_host_answers_lets_the_user_keep_it_running(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        cx.dispatch_action(Quit);
        answer(cx, "question-keep");
        close(&shell, cx);
        assert_eq!(served.left(), Left::Bye);
    }

    #[gpui::test]
    fn quitting_over_work_asks_and_stop_ends_it(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        work(&served, &shell, cx);
        cx.dispatch_action(Quit);
        answer(cx, "question-stay");
        cx.dispatch_action(Quit);
        answer(cx, "question-go");
        close(&shell, cx);
        assert_eq!(served.left(), Left::End { now: true });
    }

    /// The menu works while the window is minimized, where no window is active.
    #[gpui::test]
    fn quitting_from_the_menu_reaches_a_window_that_is_not_in_front(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        work(&served, &shell, cx);
        cx.deactivate_window();
        cx.update(|_, cx| cx.dispatch_action(&Quit));
        assert!(asks(cx));
        answer(cx, "question-stay");

        cx.deactivate_window();
        cx.update(|_, cx| cx.dispatch_action(&StopAndQuit));
        cx.run_until_parked();
        close(&shell, cx);
        assert_eq!(served.left(), Left::End { now: true });
    }

    #[test]
    fn the_question_at_quit_names_what_is_on() {
        assert_eq!(question(false, false, Some(false)), None);
        for (working, phone, connect, says) in [
            (true, true, true, "Agents are still working"),
            (false, true, false, "Phone access is on"),
            (false, false, true, "Globe Connect is on"),
            (false, true, true, "Phone access and Globe Connect are on"),
        ] {
            let (title, detail) = question(working, phone, Some(connect)).unwrap();
            assert_eq!(title, says);
            assert_eq!(detail.contains("none of your devices"), connect);
        }
    }

    #[gpui::test]
    fn quitting_twice_asks_once(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        work(&served, &shell, cx);
        cx.dispatch_action(Quit);
        cx.dispatch_action(Quit);
        answer(cx, "question-stay");
        assert!(!asks(cx));
        cx.dispatch_action(Quit);
        assert!(asks(cx));
    }

    /// An update replaced the program under an open window, and then the host
    /// died: starting the program again brings a host of the new build.
    #[test]
    fn a_window_whose_program_was_replaced_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_owned();
        let program = data.join("globe");
        let started = data.join("started");
        let script = format!("#!/bin/sh\necho >> '{}'\n", started.display());
        globe_testing::script(&program, &script);
        let (tell, heard) = async_channel::unbounded();
        let at = At {
            data: data.clone(),
            build: "old".into(),
            program: Some(program),
        };
        let reaching = thread::spawn(move || reach(at, Vec::new(), tell));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !started.exists() {
            assert!(Instant::now() < deadline, "not started after 20 s");
            thread::sleep(Duration::from_millis(5));
        }
        let listener = UnixListener::bind(globe_host::socket_path(&data).unwrap()).unwrap();
        thread::spawn(move || {
            let engine = Engine::new(None);
            for stream in listener.incoming().flatten() {
                let _ = engine.serve(stream, "new");
            }
        });
        assert!(matches!(heard.recv_blocking(), Ok(Step::Outdated)));
        reaching.join().unwrap();
        assert!(heard.recv_blocking().is_err(), "it went on");
    }

    #[gpui::test]
    fn closing_over_work_leaves_it_running(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        work(&served, &shell, cx);
        cx.dispatch_action(Quit);
        cx.run_until_parked();
        let question = cx.debug_bounds("question").unwrap();
        for button in ["question-stay", "question-keep", "question-go"] {
            let button = cx.debug_bounds(button).unwrap();
            assert!(button.left() > question.left() && button.right() < question.right());
        }
        answer(cx, "question-keep");
        close(&shell, cx);
        assert_eq!(served.left(), Left::Bye);
        assert_eq!(served.engine.working(), 1);

        // The next window says so.
        let (again, cx) = served.open(cx);
        until(cx, |cx| {
            cx.read(|cx| again.read(cx).host.says == Says::Kept(1))
        });
        assert!(cx.debug_bounds("host-note").is_some());
    }

    /// The Dock can't be asked to wait, so its Quit stops everything, as it did
    /// when the agents ran in the window.
    #[gpui::test]
    fn only_closing_the_window_leaves_agents_at_work(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        work(&served, &shell, cx);
        assert!(!stays(&shell, cx));
        close(&shell, cx);
        assert_eq!(served.left(), Left::Bye);

        let (again, cx) = served.open(cx);
        close(&again, cx);
        assert_eq!(served.left(), Left::End { now: true });
    }

    /// Nobody here knows yet what the agents do. Their process does.
    #[gpui::test]
    fn quitting_before_there_is_a_link_stops_no_agent(cx: &mut TestAppContext) {
        let served = Served::new();
        std::fs::remove_file(globe_host::socket_path(served.dir.path()).unwrap()).unwrap();
        let (shell, cx) = served.launch(cx, "test");
        cx.dispatch_action(Quit);
        assert!(!asks(cx));
        assert!(cx.read(|cx| shell.read(cx).host.keep));
        close(&shell, cx);
        assert!(served.left.try_recv().is_err());
    }

    #[gpui::test]
    fn the_phone_page_says_nothing_it_does_not_know(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        let report = |cx: &mut VisualTestContext| {
            let status = globe_host::phone::Status {
                on: true,
                ..Default::default()
            };
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.open_panel(Panel::Phone, window, cx);
                    shell.phone.update(cx, |phone, cx| phone.report(status, cx));
                })
            });
            cx.run_until_parked();
        };
        report(cx);
        assert!(cx.debug_bounds("phone-switch").is_some());
        served.cut();
        until(cx, |cx| cx.debug_bounds("phone-switch").is_none());
        assert!(!cx.read(|cx| shell.read(cx).phone.read(cx).is_on()));
        report(cx);
        assert!(cx.debug_bounds("phone-switch").is_some());
    }

    /// New words for a waiting message count, however the window goes.
    #[gpui::test]
    fn a_message_being_rewritten_keeps_its_new_words(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        work(&served, &shell, cx);
        let chat = cx.read(|cx| {
            let space = &shell.read(cx).spaces[0];
            space.threads[space.selected].clone()
        });
        let id = cx.read(|cx| chat.read(cx).id().to_owned());
        let copy = cx.read(|cx| shell.read(cx).engine.thread(&id).unwrap());
        copy.desk(Action::Enqueue("Next".into())).unwrap();
        let rewrite = |cx: &mut VisualTestContext, words: &str| {
            cx.update(|window, cx| {
                chat.update(cx, |chat, cx| {
                    let first = chat.first_queued().unwrap();
                    chat.rewrite_queued(first, window, cx);
                });
            });
            cx.run_until_parked();
            cx.simulate_input(words);
        };
        let waiting = |engine: &Engine| {
            let thread = engine.thread(&id).unwrap();
            thread.read(|t| {
                let texts = t.queue().prompts().map(|(_, prompt)| prompt.text.clone());
                (texts.collect::<Vec<_>>(), t.queue().paused())
            })
        };

        // The host is gone, and the next one numbers the messages anew.
        rewrite(cx, " step");
        served.cut();
        until(cx, |cx| cx.read(|cx| shell.read(cx).host.links == 2));
        let draft = cx.read(|cx| chat.read(cx).draft_text(cx));
        assert_eq!(draft.as_deref().map(str::trim), Some("Next step"));
        until(cx, |_| served.engine.has_window());
        assert_eq!(waiting(&served.engine).0, ["Next"]);

        // The window closes, and the work goes on with them. So does what was said about
        // the changes, and not added to the message.
        rewrite(cx, " thing");
        cx.update(|_, cx| chat.update(cx, |chat, _| chat.say_about_changes("a:1\nWhy?")));
        assert!(!stays(&shell, cx));
        close(&shell, cx);
        assert_eq!(served.left(), Left::Lost);
        assert_eq!(served.left(), Left::Bye);
        assert_eq!(waiting(&served.engine).0, ["Next thing"]);
        let draft = served.engine.thread(&id).unwrap().record().draft;
        assert!(draft.ends_with("a:1\nWhy?"), "{draft}");
    }

    /// The window reads them before it has a link, which refuses every change.
    #[gpui::test]
    fn threads_nobody_used_for_weeks_are_settled_at_launch(cx: &mut TestAppContext) {
        let served = Served::new();
        let root = served.dir.path().join("project").canonicalize().unwrap();
        for title in ["One", "Two", "Three"] {
            let mut record = Record::new(root.clone());
            record.title = title.into();
            let prompt = Command::Prompt("Go".into());
            record.session.apply(Event::Sent(prompt));
            let outcome = Outcome::Completed;
            record.session.apply(Event::TurnFinished { outcome });
            record.updated_ms = 1;
            History::new(served.dir.path().into())
                .save(&record)
                .unwrap();
        }
        let (shell, cx) = served.open(cx);
        until(cx, |cx| {
            cx.read(|cx| {
                let threads = &shell.read(cx).spaces[0].threads;
                let settled = |chat: &&Entity<Chat>| chat.read(cx).summary().settled;
                threads.len() == 3 && threads.iter().filter(settled).count() == 2
            })
        });
    }

    #[gpui::test]
    fn a_host_that_keeps_dying_is_left_until_the_user_tries_again(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.open(cx);
        // Each cut waits for the window to have linked again.
        for links in 1..=3 {
            until(cx, |cx| cx.read(|cx| shell.read(cx).host.links == links));
            served.cut();
        }
        until(cx, |cx| {
            cx.read(|cx| shell.read(cx).host.says == Says::Gone)
        });
        // The engine hears of the last cut in its own time.
        until(cx, |_| !served.engine.has_window());
        assert_eq!(cx.read(|cx| shell.read(cx).host.links), 3);
        cx.update(|window, cx| shell.update(cx, |shell, cx| shell.try_again(window, cx)));
        until(cx, |_| served.engine.has_window());
    }

    #[gpui::test]
    fn another_builds_host_is_told_to_finish_and_can_be_stopped(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.launch(cx, "a newer build");
        until(cx, |cx| {
            cx.read(|cx| shell.read(cx).host.says == Says::Updating)
        });
        assert_eq!(served.left(), Left::End { now: false });
        // Its turns aren't in this window's count, but they may be running.
        cx.dispatch_action(Quit);
        assert!(asks(cx));
        answer(cx, "question-stay");
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.stop_old(cx)));
        assert_eq!(served.left(), Left::End { now: true });
        assert!(!served.engine.has_window());
    }

    #[gpui::test]
    fn closing_with_text_that_no_host_has_asks_first(cx: &mut TestAppContext) {
        let served = Served::new();
        let (shell, cx) = served.launch(cx, "a newer build");
        until(cx, |cx| {
            cx.read(|cx| shell.read(cx).host.says == Says::Updating)
        });
        assert!(!stays(&shell, cx), "nothing to lose");
        cx.update(|window, cx| shell.update(cx, |shell, cx| shell.focus_page(window, cx)));
        cx.simulate_input("Typed meanwhile");
        assert!(stays(&shell, cx));
        answer(cx, "question-stay");
    }

    /// The window tells its threads both before it has a link.
    #[gpui::test]
    fn a_new_window_knows_the_repository_and_the_answer_about_instructions(
        cx: &mut TestAppContext,
    ) {
        let served = Served::new();
        for arguments in ["init -q", "commit -q --allow-empty -m First"] {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(arguments.split(' '))
                .current_dir(served.dir.path().join("project"))
                .status();
            assert!(done.unwrap().success());
        }
        let preferences = served.dir.path().join("spaces.json");
        let mut settings = Settings::load(&preferences).unwrap();
        settings.projects[0].instructions = Some(true);
        settings.save(&preferences).unwrap();
        let (shell, cx) = served.open(cx);
        let id = cx.read(|cx| shell.read(cx).spaces[0].threads[0].read(cx).id().to_owned());
        until(cx, |_| served.engine.thread(&id).is_some());
        for engine in [&served.engine, &cx.read(|cx| shell.read(cx).engine.clone())] {
            let thread = engine.thread(&id).unwrap();
            assert_eq!(thread.read(|t| t.instructions()), Some(true));
            assert!(thread.read(|t| t.repository()));
        }
    }
}
