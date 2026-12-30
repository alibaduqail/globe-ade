//! `globe-server` on Globe Connect, against the real relay on this computer with
//! a stand-in for GitHub. The tests need Node and the relay's packages:
//!
//! ```sh
//! (cd relay && corepack enable && pnpm install --frozen-lockfile)
//! cargo test -p globe-server --test online -- --include-ignored
//! ```

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

#[path = "../../globe-host/tests/cloud/mod.rs"]
mod cloud;
#[path = "../../globe-remote/tests/common/mod.rs"]
mod common;
mod machine;

use cloud::{Cloud, person};
use common::{Computer, Phone, settings};
use globe_connect::{Members, list::Kind};
use globe_host::connect::{Ask, Connect, Setup, State, Status};
use globe_remote::Connections;
use machine::{Machine, PROGRAM, Terminal, pack, until};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::Duration,
};

/// Answers each prompt with the recorded reply, and waits in the middle until
/// `go` is in this folder.
fn talk() -> String {
    common::talker("@DIR@".as_ref())
}

/// A phone that is the first device of an account.
struct Owner {
    connect: Connect,
    told: Receiver<Status>,
    last: Status,
    folder: PathBuf,
    person: u32,
    _engine: Computer,
}

impl Owner {
    fn new(cloud: &Cloud) -> Self {
        let engine = Computer::new("#!/bin/sh\n");
        let folder = engine.folder().join("data");
        let setup = Setup {
            folder: folder.clone(),
            kind: Kind::Phone,
            name: "Test phone".into(),
            relay: Some(cloud.relay()),
            connections: Connections::default(),
            boards: None,
            alerts: None,
        };
        let (tell, told) = mpsc::channel();
        let connect = Connect::start(engine.engine.clone(), setup, move |status| {
            let _ = tell.send(status.clone());
        });
        let mut owner = Self {
            connect,
            told,
            last: Status::default(),
            folder,
            person: person(),
            _engine: engine,
        };
        owner.connect.ask(Ask::SignIn);
        let status = owner.until(|s| matches!(s.state, State::SigningIn { .. }));
        let State::SigningIn { link } = status.state else {
            unreachable!()
        };
        cloud.tell(&format!("sign-in {link} {}", owner.person));
        owner.until(|s| s.state == State::On);
        owner
    }

    #[track_caller]
    fn until(&mut self, wanted: impl Fn(&Status) -> bool) -> Status {
        while !wanted(&self.last) {
            match self.told.recv_timeout(Duration::from_secs(30)) {
                Ok(status) => self.last = status,
                Err(_) => panic!("still {:#?}", self.last),
            }
        }
        self.last.clone()
    }

    /// Opens the one request to join. Returns its number and its code.
    #[track_caller]
    fn open(&mut self) -> (u64, String) {
        let status = self.until(|s| s.requests.len() == 1);
        let join = status.requests[0].join;
        self.connect.ask(Ask::Open(join));
        let status = self.until(|s| s.requests.iter().any(|one| one.code.is_some()));
        let code = status.requests[0].code.clone().unwrap();
        (join, code.replace(' ', ""))
    }

    fn sees_server_go(&mut self) {
        self.until(|s| !s.devices.iter().any(|d| d.kind == Kind::Server && d.online));
    }

    /// Opens the server over Globe Connect, once it can be reached.
    fn opens_server(&mut self) -> Phone {
        let server = |s: &Status| {
            let mut devices = s.devices.iter();
            devices.find(|d| d.kind == Kind::Server && d.online)?;
            s.devices.iter().find(|d| d.kind == Kind::Server).cloned()
        };
        let status = self.until(|s| server(s).is_some());
        let id = server(&status).unwrap().id;
        let members = Members::load(&self.folder.join("connect"));
        let members = members.unwrap().unwrap();
        let relay = Cloud::shared().relay();
        let open = globe_connect::open(&relay, &members, &id);
        Phone::sealed(async_io::block_on(open).unwrap())
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.connect.shutdown();
    }
}

/// Follows the link that `up` shows, as `person`.
fn sign_in(up: &mut Terminal, cloud: &Cloud, person: u32) {
    let after = up.shows("to sign in:\n  ");
    until("the whole link", || up.text().contains("&name="));
    let link = up.shows("to sign in:\n  ");
    let link = link.lines().next().unwrap_or(&after);
    cloud.tell(&format!("sign-in {link} {person}"));
}

/// The numbers that `up` shows.
fn numbers(up: &mut Terminal) -> String {
    let after = up.shows("\"Test phone\" should show: ");
    up.shows("[y/n] ");
    let shown = after.lines().next().unwrap().to_owned();
    assert_eq!(shown.len(), 7, "{shown}");
    shown.replace(' ', "")
}

/// Joins as a person does, with both screens in sight.
fn joined(machine: &Machine, owner: &mut Owner, cloud: &Cloud, program: &str) {
    let mut up = machine.start(program, &["up"]);
    sign_in(&mut up, cloud, owner.person);
    up.shows("Signed in as ");
    up.shows("Approve \"");
    let (join, code) = owner.open();
    assert_eq!(numbers(&mut up), code);
    up.types("y");
    up.shows("Now approve it there.");
    owner.connect.ask(Ask::Approve(join));
    let said = up.ended();
    assert!(said.worked, "{}", said.text);
    assert!(
        said.text.contains("This server is on Globe Connect as "),
        "{}",
        said.text
    );
    owner.connect.ask(Ask::Close(join));
}

fn start_thread(app: &mut Phone, text: &str) -> String {
    app.send("watch_threads", Value::Null);
    let list = app.find(|m| m["type"] == "list");
    let space = &list["spaces"][0];
    let started = app.result(
        "start_thread",
        json!({"space": space["id"], "text": text, "settings": settings()}),
    );
    started["thread"].as_str().unwrap().into()
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_server_joins_works_and_has_everything_again_after_a_restart() {
    let cloud = Cloud::shared();
    let mut owner = Owner::new(cloud);
    let machine = Machine::new(&cloud.origin, &talk());
    let project = machine.project("paper-planes");
    joined(&machine, &mut owner, cloud, PROGRAM);
    // It is on already, so nobody has to answer.
    let said = machine.globe(&["up"]);
    assert!(said.worked, "{}", said.text);
    assert!(!said.text.contains("to sign in:"), "{}", said.text);
    assert!(machine.globe(&["add", "paper-planes"]).worked);

    let mut app = owner.opens_server();
    let features = app.hello["features"].as_array().unwrap();
    assert!(features.iter().any(|feature| feature == "board"));
    assert!(features.iter().any(|feature| feature == "board_actions"));
    assert_eq!(app.result("watch_boards", Value::Null)["kind"], "done");
    let boards = app.find(|m| m["type"] == "boards");
    assert_eq!(
        boards["boards"][0]["space"],
        globe_engine::engine::space_id(&project)
    );
    let thread = start_thread(&mut app, "What is a git worktree?");
    let mut watched = app.watch_thread(&thread, None);
    watched.until(&mut app, |w| w.text().contains(common::HALF));
    let mut more = common::prompt(&thread, "And a branch?");
    more["settings"] = watched.status["settings"].clone();
    more["seen"] = more["settings"].clone();
    assert_eq!(app.result("send_prompt", more)["kind"], "queued");
    let said = machine.globe(&["status"]).text;
    assert!(said.contains("1 agent works."), "{said}");
    assert!(said.contains("Globe Connect is on as "), "{said}");

    // The space stays while an agent works there, unless a person says so.
    let mut remove = machine.start(PROGRAM, &["remove", "paper-planes"]);
    remove.shows("Stop there and remove the space?");
    remove.types("n");
    assert!(!remove.ended().worked);
    assert_eq!(machine.processes("talk"), 1);

    // SIGTERM in the middle of the turn. Its systemd starts it again.
    let pid = machine.pid();
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status();
    assert!(killed.unwrap().success());
    until("a new host", || machine.pid() != pid);
    until("the agent to be gone", || machine.processes("talk") == 0);
    owner.sees_server_go();
    let mut app = owner.opens_server();
    let mut watched = app.watch_thread(&thread, None);
    watched.until(&mut app, |w| w.status.is_object());
    assert!(watched.text().contains(common::HALF), "{}", watched.text());
    let queue = &watched.status["queue"];
    assert_eq!(queue["prompts"][0]["text"], "And a branch?", "{queue}");

    // The thread goes on, and then the space goes with its threads kept.
    machine.mark("go");
    let mut again = common::prompt(&thread, "Go on");
    again["settings"] = watched.status["settings"].clone();
    again["seen"] = again["settings"].clone();
    app.result("send_prompt", again);
    watched.until(&mut app, |w| w.finished(2));
    // Stopped agents leave their queue paused, as in the window.
    assert_eq!(watched.status["queue"]["paused"], true);
    // A phone that watches a thread which closes has to connect again, maybe
    // before it hears that the space is gone. This one watches only the list.
    let mut app = owner.opens_server();
    app.send("watch_threads", Value::Null);
    app.find(|m| m["type"] == "list");
    assert!(machine.globe(&["remove", "paper-planes"]).worked);
    app.find(|m| m["type"] == "remove_space");
    assert!(project.exists());
    assert!(machine.globe(&["add", "paper-planes"]).worked);
    let mut app = owner.opens_server();
    app.send("watch_threads", Value::Null);
    let list = app.find(|m| m["type"] == "list");
    assert_eq!(list["threads"][0]["id"], thread.as_str(), "{list}");

    let said = machine.globe(&["leave"]);
    assert!(said.worked, "{}", said.text);
    assert!(
        said.text
            .contains("This server is not on Globe Connect any more."),
        "{}",
        said.text
    );
    assert!(!machine.data().join("connect/device.json").exists());
    owner.until(|s| s.devices.len() == 1);
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_server_does_not_join_when_somebody_says_no() {
    let cloud = Cloud::shared();
    let machine = Machine::new(&cloud.origin, "#!/bin/sh\n");
    // It can't be the first device.
    let mut up = machine.start(PROGRAM, &["up"]);
    sign_in(&mut up, cloud, person());
    let said = up.ended();
    assert!(!said.worked);
    assert!(
        said.text.contains("phone or your computer first"),
        "{}",
        said.text
    );

    // The numbers differ.
    let mut owner = Owner::new(cloud);
    let mut up = machine.start(PROGRAM, &["up"]);
    sign_in(&mut up, cloud, owner.person);
    assert!(!up.text().contains("computer first"), "{}", up.text());
    let (join, _) = owner.open();
    numbers(&mut up);
    up.types("perhaps");
    up.shows("[y/n] Does it show");
    up.types("n");
    let said = up.ended();
    assert!(!said.worked);
    assert!(said.text.contains("codes were different"), "{}", said.text);
    assert!(!machine.data().join("connect").exists());
    owner.connect.ask(Ask::Refuse(join));
    owner.until(|s| s.requests.is_empty());

    // The other device refuses, while the question is open. A `y` after that
    // says nothing.
    let mut up = machine.start(PROGRAM, &["up"]);
    sign_in(&mut up, cloud, owner.person);
    let (join, _) = owner.open();
    numbers(&mut up);
    owner.connect.ask(Ask::Refuse(join));
    let said = up.ended();
    assert!(!said.worked);
    assert!(said.text.contains("refused"), "{}", said.text);

    // The terminal is closed at the question. The next `up` goes on from there.
    owner.until(|s| s.requests.is_empty());
    let mut up = machine.start(PROGRAM, &["up"]);
    sign_in(&mut up, cloud, owner.person);
    let (join, code) = owner.open();
    numbers(&mut up);
    drop(up);
    let mut up = machine.start(PROGRAM, &["up"]);
    assert_eq!(numbers(&mut up), code);
    up.types("y");
    owner.connect.ask(Ask::Approve(join));
    assert!(up.ended().worked);
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn an_update_waits_for_the_agents() {
    let cloud = Cloud::shared();
    let mut owner = Owner::new(cloud);
    let machine = Machine::new(&cloud.origin, &talk());
    machine.project("paper-planes");
    let program = machine.project(".local/bin").join("globe-server");
    fs::copy(PROGRAM, &program).unwrap();
    let program = program.to_str().unwrap().to_owned();
    joined(&machine, &mut owner, cloud, &program);
    // Invoke the installed executable, whose build stamp matches its host.
    assert!(
        machine
            .start(&program, &["add", "paper-planes"])
            .ended()
            .worked
    );
    let mut app = owner.opens_server();
    let thread = start_thread(&mut app, "What is a git worktree?");
    let mut watched = app.watch_thread(&thread, None);
    watched.until(&mut app, |w| w.text().contains(common::HALF));

    let uname = "#!/bin/sh\n[ \"$1\" = -s ] && echo Linux || echo x86_64\n";
    globe_testing::script(&machine.folder.join("bin/uname"), uname);
    let newer = machine.folder.join("release");
    fs::create_dir(&newer).unwrap();
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && echo 9.9.9 && exit\nexec '{PROGRAM}' \"$@\"\n"
    );
    globe_testing::script(&newer.join("globe-server"), &script);
    pack(&machine, "globe-server-x86_64-linux.tar.gz", &newer);
    let pid = machine.pid();
    let mut update = machine.start(&program, &["update"]);
    update.shows("1 agent works.");
    update.types("");
    let said = update.ended();
    assert!(said.worked, "{}", said.text);
    assert!(
        said.text
            .contains("It starts when the agents have finished."),
        "{}",
        said.text
    );
    assert_eq!(machine.pid(), pid);
    machine.mark("go");
    watched.until(&mut app, |w| w.finished(1));
    until("the new one", || machine.pid() != pid);
    owner.sees_server_go();
    let mut app = owner.opens_server();
    let mut watched = app.watch_thread(&thread, None);
    watched.until(&mut app, |w| w.finished(1));
}
