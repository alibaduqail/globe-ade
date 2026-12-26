//! Two other computers in the window, over the real relay on this computer. The
//! window is drawn off screen with the real fonts, and a picture is kept of each
//! step. Its host is a process of its own, all data is in temporary folders, and
//! scripts stand in for the agents. It needs Node and the relay's packages:
//!
//! (cd relay && pnpm install --frozen-lockfile)
//! ELSEWHERE_PICTURES=<folder> cargo test -p globe --lib over_the_relay -- --ignored

#[path = "../../../../globe-host/tests/cloud/mod.rs"]
mod cloud;

use crate::{
    chat::Chat,
    shell::{
        Shell, Startup,
        host::{
            At,
            elsewhere::computer::{ALLOW, Computer, TEXT, git, replay},
        },
    },
    spaces::{Project, Settings},
    theme::Theme,
};
use cloud::Cloud;
use globe_connect::list::Kind;
use globe_engine::{engine::Space, history::Record, models::Model};
use globe_host::connect::{Ask, Connect, Setup, State, Status};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, HeadlessAppContext, KeyDownEvent,
    Keystroke, PlatformInput, Window, px, size,
};
use std::{
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// Where the host of the window keeps its data.
const DATA: &str = "GLOBE_TEST_ELSEWHERE_DATA";
const PERSON: u32 = 1;

/// The window's host. Does nothing when run as a test.
#[test]
fn host_process() {
    let Some(data) = std::env::var_os(DATA).map(PathBuf::from) else {
        return;
    };
    let _ = globe_host::run(globe_host::Options {
        program: Some(data.join("agent")),
        data,
        build: "test".into(),
        kind: Kind::Computer,
        idle: Duration::from_millis(500),
        tailscale: "/no-tailscale".into(),
        shown: None,
        bridge: None,
    });
}

/// Ends with the test, whatever happens.
struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Another computer that is on Globe Connect.
struct There {
    computer: Computer,
    connect: Connect,
    status: Arc<Mutex<Status>>,
}

impl There {
    fn new(
        cloud: &Cloud,
        kind: Kind,
        name: &str,
        space: (&str, &str, usize),
        script: &str,
    ) -> Self {
        let computer = Computer::new(script);
        let theme = Theme::for_space(space.2);
        computer.engine.set_spaces(vec![Space {
            root: computer.project(),
            name: space.0.into(),
            symbol: space.1.into(),
            colors: (theme.top.colors().0, theme.bottom.colors().0),
            model: Model::default(),
            instructions: None,
        }]);
        let setup = Setup {
            folder: computer.folder().join("data"),
            kind,
            name: name.into(),
            relay: Some(cloud.relay()),
            connections: Default::default(),
            boards: None,
            alerts: None,
        };
        let status = Arc::<Mutex<Status>>::default();
        let told = status.clone();
        let connect = Connect::start(computer.engine.clone(), setup, move |status| {
            *told.lock().unwrap() = status.clone();
        });
        Self {
            computer,
            connect,
            status,
        }
    }

    fn state(&self) -> State {
        self.status.lock().unwrap().state.clone()
    }
}

impl Drop for There {
    fn drop(&mut self) {
        self.connect.shutdown();
    }
}

/// The window and who sits in front of it.
struct Desk {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    out: PathBuf,
    started: Instant,
}

impl Desk {
    fn act<T>(&mut self, act: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) -> T) -> T {
        let shell = self.shell.clone();
        let done = self.cx.update_window(self.window, |_, window, cx| {
            shell.update(cx, |shell, cx| act(shell, window, cx))
        });
        self.cx.run_until_parked();
        done.unwrap()
    }

    #[track_caller]
    fn until<T>(&mut self, mut look: impl FnMut(&Shell, &App) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            if let Some(found) = self.act(|shell, _, cx| look(shell, cx)) {
                return found;
            }
            assert!(Instant::now() < deadline, "not there after 40 s");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Asks the host as the window does. The browser stays closed.
    fn ask(&mut self, ask: Ask) {
        let ask = serde_json::to_value(globe_host::Asked::Connect(ask)).unwrap();
        self.act(|shell, _, _| shell.engine.ask_host(ask));
    }

    fn status<T>(&mut self, look: impl Fn(&Status) -> Option<T>) -> T {
        self.until(|shell, cx| look(shell.connect.read(cx).status()))
    }

    fn sign_in(&mut self, cloud: &Cloud) {
        self.ask(Ask::SignIn);
        let link = self.status(|status| link(&status.state));
        cloud.tell(&format!("sign-in {link} {PERSON}"));
        self.status(|status| (status.state == State::On).then_some(()));
    }

    /// Lets a computer in, with both codes in sight.
    fn lets_in(&mut self, there: &There, cloud: &Cloud) {
        there.connect.ask(Ask::SignIn);
        let link = self.until(|_, _| link(&there.state()));
        cloud.tell(&format!("sign-in {link} {PERSON}"));
        let join = self.status(|status| Some(status.requests.first()?.join));
        self.ask(Ask::Open(join));
        let code = self.status(|status| status.requests.first()?.code.clone());
        let round = self.until(|_, _| match there.state() {
            State::Compare {
                round, code: shown, ..
            } => (shown == code).then_some(round),
            _ => None,
        });
        there.connect.ask(Ask::CodesMatch(round));
        self.ask(Ask::Approve(join));
        self.until(|_, _| (there.state() == State::On).then_some(()));
        self.ask(Ask::Close(join));
    }

    /// Types into whatever has the keyboard, and presses Enter.
    fn prompt(&mut self, text: &str) {
        let typed = self.cx.update_window(self.window, |_, window, cx| {
            for char in text.chars() {
                let key = Keystroke {
                    key: char.to_string(),
                    key_char: Some(char.to_string()),
                    ..Default::default()
                };
                window.dispatch_keystroke(key, cx);
            }
            let enter = KeyDownEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            window.dispatch_event(PlatformInput::KeyDown(enter), cx);
        });
        typed.unwrap();
        self.cx.run_until_parked();
    }

    /// Waits until the reply on screen has these words.
    fn reads(&mut self, words: &str) {
        self.until(|shell, cx| {
            let space = &shell.spaces[shell.active];
            let chat = space.threads[space.selected].read(cx);
            chat.transcript(cx).contains(words).then_some(())
        });
    }

    /// Waits until the computer on screen can or can't be used.
    fn reached(&mut self, wanted: bool) {
        self.until(|shell, cx| {
            let computer = shell.spaces[shell.active].computer.as_ref()?;
            (computer.read(cx).line().is_none() == wanted).then_some(())
        });
    }

    fn picture(&mut self, name: &str) {
        self.act(|_, _, cx| cx.notify());
        let picture = self.cx.capture_screenshot(self.window).unwrap();
        picture.save(self.out.join(format!("{name}.png"))).unwrap();
        println!("{:>6.1?} {name}", self.started.elapsed());
    }
}

fn link(state: &State) -> Option<String> {
    match state {
        State::SigningIn { link } => Some(link.clone()),
        _ => None,
    }
}

fn title(chat: &Entity<Chat>, cx: &App) -> String {
    chat.read(cx).summary().title.into_owned()
}

/// Adds a thread that has changed some files in its worktree.
fn changed_files(computer: &Computer) {
    let project = computer.project();
    std::fs::create_dir(project.join("src")).unwrap();
    let wing =
        "/// Folds one wing of the plane.\npub fn fold(side: Side) {\n    bend(side, 90);\n}\n";
    std::fs::write(project.join("src/wing.rs"), wing).unwrap();
    git(&project, &["init", "-b", "main"]);
    git(&project, &["add", "src"]);
    git(&project, &["commit", "-m", "Base"]);
    let mut record = Record::new(project);
    record.title = "Fold the wings".into();
    let (asked, said) = ("Fold the wings twice.", "Both wings are folded twice now.");
    record.session.import_exchange(asked.into(), said.into());
    let (_, root) = computer.branched(record);
    let wing = wing.replace("90);\n", "90);\n    crease(side);\n    bend(side, 45);\n");
    std::fs::write(root.join("src/wing.rs"), wing).unwrap();
    std::fs::write(root.join("src/crease.rs"), "pub fn crease(side: Side) {}\n").unwrap();
    std::fs::write(root.join("plan.png"), [0; 64]).unwrap();
}

#[test]
#[ignore = "writes pictures, and needs Node and the relay's packages"]
fn over_the_relay() {
    let Some(out) = std::env::var_os("ELSEWHERE_PICTURES").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&out).unwrap();
    let cloud = Cloud::start();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().canonicalize().unwrap();
    let root = data.join("kite-shop");
    std::fs::create_dir(&root).unwrap();
    globe_testing::script(&data.join("agent"), &replay(TEXT, &[]));
    let preferences = data.join("spaces.json");
    let project = Project {
        root,
        theme: Theme::for_space(0),
        profile: Default::default(),
        last_thread: None,
        groups: Default::default(),
        used_ms: 0,
        seen: 0,
        instructions: None,
        drafts: Default::default(),
    };
    let settings = Settings {
        projects: vec![project],
        ..Default::default()
    };
    settings.save(&preferences).unwrap();
    let host = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "shell::elsewhere::pictures::host_process"])
        .env(DATA, &data)
        .env("HOME", &data)
        .env("GLOBE_TEST_CLIS", &data)
        .env("GLOBE_RELAY", &cloud.origin)
        .stdout(Stdio::null())
        .spawn();
    let _host = Host(host.unwrap());

    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_platform_apple::AppleTextSystem::new()),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx.update(crate::initialize);
    cx.update(|cx| cx.set_reduce_motion(true));
    let mut startup = Startup::begin(Some(preferences));
    startup.host = Some(At {
        data,
        build: "test".into(),
        program: None,
    });
    let mut made = None;
    let window = cx.open_window(size(px(1100.), px(760.)), |window, cx| {
        let shell = cx.new(|cx| Shell::new(startup, window, cx));
        made = Some(shell.clone());
        cx.new(|cx| gpui_component::Root::new(shell, window, cx))
    });
    let mut desk = Desk {
        cx,
        window: window.unwrap().into(),
        shell: made.unwrap(),
        out,
        started: Instant::now(),
    };

    desk.act(|shell, _, _| shell.welcome = None);
    desk.sign_in(&cloud);
    desk.picture("01-only-this-computer");
    let studio = There::new(
        &cloud,
        Kind::Computer,
        "Studio",
        ("paper-planes", "PP", 2),
        &replay(TEXT, &[(" second (", "go")]),
    );
    let server = There::new(
        &cloud,
        Kind::Server,
        "Garden server",
        ("lighthouse", "LH", 1),
        &replay(ALLOW, &[]),
    );
    desk.lets_in(&studio, &cloud);
    desk.lets_in(&server, &cloud);
    desk.until(|shell, _| (shell.spaces.len() == 3).then_some(()));
    desk.picture("02-two-more-came");
    desk.act(|shell, window, cx| shell.open_finder(window, cx));
    desk.picture("03-list-of-spaces");
    desk.act(|shell, window, cx| shell.close_finder(window, cx));

    let at = |desk: &mut Desk, name: &'static str| {
        let index = desk.until(|shell, _| {
            let mut spaces = shell.spaces.iter();
            spaces.position(|space| space.project.name() == name)
        });
        desk.act(|shell, window, cx| shell.switch(index, window, cx));
    };
    at(&mut desk, "paper-planes");
    desk.reached(true);
    desk.picture("04-a-new-thread-there");
    desk.prompt("What is a git worktree?");
    desk.reads("lets you");
    desk.picture("05-half-a-reply");

    studio.connect.ask(Ask::Switch(false));
    desk.reached(false);
    desk.prompt("And how do I remove one?");
    desk.picture("06-off-during-the-reply");
    desk.act(|shell, window, cx| shell.open_finder(window, cx));
    desk.picture("07-off-in-the-list");
    desk.act(|shell, window, cx| shell.close_finder(window, cx));
    studio.computer.release("go");
    studio.connect.ask(Ask::Switch(true));
    desk.reached(true);
    desk.reads("check out a second");
    desk.picture("08-back-with-the-whole-reply");

    changed_files(&studio.computer);
    let thread = desk.until(|shell, cx| {
        let threads = &shell.spaces[shell.active].threads;
        let branched = |chat: &&Entity<Chat>| title(chat, cx) == "Fold the wings";
        Some(threads.iter().find(branched)?.entity_id())
    });
    desk.act(|shell, window, cx| shell.select_thread(thread, window, cx));
    desk.reads("folded");
    desk.act(|shell, window, cx| {
        let space = &shell.spaces[shell.active];
        let chat = space.threads[space.selected].clone();
        chat.update(cx, |chat, cx| chat.open_review(window, cx));
    });
    // The binary and the new source file sort ahead of the modified file.
    let wing = desk.until(|shell, cx| {
        let space = &shell.spaces[shell.active];
        let says = space.threads[space.selected].read(cx).review_text(cx)?;
        says.lines()
            .position(|line| line.ends_with("M Unstaged src/wing.rs"))
    });
    desk.cx
        .update_window(desk.window, |_, window, cx| {
            for _ in 0..wing {
                window.dispatch_event(
                    PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: Keystroke::parse("down").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
            }
        })
        .unwrap();
    desk.until(|shell, cx| {
        let space = &shell.spaces[shell.active];
        let says = space.threads[space.selected].read(cx).review_text(cx)?;
        says.contains("+    crease(").then_some(())
    });
    desk.picture("09-what-the-agent-changed");

    at(&mut desk, "lighthouse");
    desk.reached(true);
    desk.prompt("Make a file");
    desk.until(|shell, cx| {
        let space = shell
            .spaces
            .iter()
            .find(|s| s.project.name() == "lighthouse")?;
        let waits = |chat: &Entity<Chat>| chat.read(cx).summary().needs_attention;
        space.threads.iter().any(waits).then_some(())
    });
    desk.picture("10-it-asks");
    at(&mut desk, "kite-shop");
    desk.picture("11-asks-from-another-space");
    desk.act(|shell, window, cx| shell.open_finder(window, cx));
    desk.picture("12-asks-in-the-list");
    desk.act(|shell, _, cx| shell.shutdown(cx));
}
