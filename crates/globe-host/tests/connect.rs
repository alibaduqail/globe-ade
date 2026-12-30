//! Globe Connect of a host. The tests that are ignored run against the real
//! relay on this computer, with a stand-in for GitHub. They need Node and the
//! relay's packages:
//!
//! ```sh
//! (cd relay && corepack enable && pnpm install --frozen-lockfile)
//! cargo test -p globe-host --test connect -- --include-ignored
//! ```

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod cloud;
#[path = "../../globe-remote/tests/common/mod.rs"]
mod common;

use async_io::block_on;
use async_tungstenite::tungstenite;
use cloud::{Cloud, person};
use common::{ALLOW, Computer, Phone, TEXT, prompt, replay};
use globe_connect::{
    Broken, Keys, Members,
    list::{Change, Device as Listed, Kind, List, values},
    relay::{self, Relay},
    testing,
};
use globe_engine::engine::{Engine, Feed};
use globe_host::connect::{Ask, Connect, Device, Fix, Setup, State, Status};
use globe_remote::{Channels, Connections};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

/// How long a status may take. A lost connection is tried again within seconds.
const PATIENCE: Duration = Duration::from_secs(30);

/// Where the host of a test keeps its data.
const DATA: &str = "GLOBE_TEST_CONNECT_DATA";

/// Globe on one device.
struct Globe {
    connect: Connect,
    told: Receiver<Status>,
    last: Status,
    folder: PathBuf,
    computer: Computer,
}

impl Globe {
    fn new(relay: Option<Arc<Relay>>, kind: Kind, name: &str, script: &str) -> Self {
        let computer = Computer::new(script);
        let folder = computer.folder().join("data");
        let (connect, told) = Self::begin(&computer, &folder, relay, kind, name);
        Self {
            connect,
            told,
            last: Status::default(),
            folder,
            computer,
        }
    }

    fn begin(
        computer: &Computer,
        folder: &Path,
        relay: Option<Arc<Relay>>,
        kind: Kind,
        name: &str,
    ) -> (Connect, Receiver<Status>) {
        let setup = Setup {
            folder: folder.into(),
            kind,
            name: name.into(),
            relay,
            connections: Connections::default(),
            boards: None,
            alerts: None,
        };
        let (tell, told) = mpsc::channel();
        let connect = Connect::start(computer.engine.clone(), setup, move |status| {
            let _ = tell.send(status.clone());
        });
        (connect, told)
    }

    /// Quits, and starts again later.
    fn again(&mut self, relay: Arc<Relay>, kind: Kind) {
        self.connect.shutdown();
        let folder = self.folder.clone();
        let (connect, told) = Self::begin(&self.computer, &folder, Some(relay), kind, "Again");
        (self.connect, self.told) = (connect, told);
        self.last = Status::default();
    }

    /// Reads on until a status is as wanted. Looks at the last one first.
    #[track_caller]
    fn until(&mut self, wanted: impl Fn(&Status) -> bool) -> Status {
        while !wanted(&self.last) {
            match self.told.recv_timeout(PATIENCE) {
                Ok(status) => {
                    if env::var_os("GLOBE_TEST_SHOW").is_some() {
                        println!(
                            "{:?} {:?} {:?}",
                            Instant::now(),
                            status.state,
                            status.notice
                        );
                    }
                    self.last = status;
                }
                Err(_) => panic!("still {:#?}", self.last),
            }
        }
        self.last.clone()
    }

    #[track_caller]
    fn sign_in(&mut self, cloud: &Cloud, person: u32) {
        self.connect.ask(Ask::SignIn);
        let status = self.until(|s| matches!(s.state, State::SigningIn { .. }));
        let State::SigningIn { link } = status.state else {
            unreachable!()
        };
        cloud.tell(&format!("sign-in {link} {person}"));
    }

    /// The round and the code that this new device shows.
    #[track_caller]
    fn compare(&mut self) -> (u64, String, Option<String>) {
        let status = self.until(|s| matches!(s.state, State::Compare { .. }));
        match status.state {
            State::Compare {
                round, code, by, ..
            } => (round, code, by),
            _ => unreachable!(),
        }
    }

    /// Opens the one request to join. Returns its number and its code.
    #[track_caller]
    fn open(&mut self) -> (u64, String) {
        let status = self.until(|s| !s.requests.is_empty());
        let join = status.requests[0].join;
        self.connect.ask(Ask::Open(join));
        let status = self.until(|s| s.requests.iter().any(|one| one.code.is_some()));
        (join, status.requests[0].code.clone().unwrap())
    }

    /// Lets `other` in, as the person does with both screens in sight.
    #[track_caller]
    fn lets_in(&mut self, other: &mut Self, cloud: &Cloud, person: u32) {
        other.sign_in(cloud, person);
        let (join, code) = self.open();
        let (round, shown, _) = other.compare();
        assert_eq!(shown, code);
        other.connect.ask(Ask::CodesMatch(round));
        self.connect.ask(Ask::Approve(join));
        other.until(|s| s.state == State::On);
        self.let_go(join);
    }

    /// The code stays on this screen until the person is done with it.
    #[track_caller]
    fn let_go(&mut self, join: u64) {
        let status = self.until(|s| s.requests.iter().any(|one| one.approved));
        assert!(status.requests[0].code.is_some());
        self.connect.ask(Ask::Close(join));
        self.until(|s| s.requests.is_empty());
    }

    fn id(&self) -> String {
        let this = |device: &&Device| device.this;
        self.last.devices.iter().find(this).unwrap().id.clone()
    }

    /// What this device keeps, to open another one with.
    fn members(&self) -> Members {
        let folder = self.folder.join("connect");
        Members::load(&folder).unwrap().expect("joined")
    }

    fn opens(&self, other: &str, cloud: &Cloud) -> Result<Phone, Broken> {
        let relay = cloud.relay();
        let members = self.members();
        block_on(globe_connect::open(&relay, &members, other)).map(Phone::sealed)
    }
}

impl Drop for Globe {
    fn drop(&mut self) {
        self.connect.shutdown();
    }
}

fn globe(cloud: &Cloud, kind: Kind, name: &str) -> Globe {
    Globe::new(Some(cloud.relay()), kind, name, &replay(TEXT, &[]))
}

/// This device alone, and whoever it lets in from now on.
fn remove(device: impl Into<String>) -> Ask {
    let devices = vec![device.into()];
    let entries = usize::MAX;
    Ask::Remove { devices, entries }
}

fn names(status: &Status) -> Vec<&str> {
    status.devices.iter().map(|d| d.name.as_str()).collect()
}

fn notice(status: &Status, words: &str) -> bool {
    status.notice.as_ref().is_some_and(|n| n.contains(words))
}

/// A computer that is the first device, and a phone that it let in.
fn pair(cloud: &Cloud, script: &str) -> (Globe, Globe, u32) {
    let person = person();
    let relay = Some(cloud.relay());
    let mut computer = Globe::new(relay, Kind::Computer, "Test computer", script);
    computer.sign_in(cloud, person);
    computer.until(|s| s.state == State::On);
    let mut phone = globe(cloud, Kind::Phone, "Test phone");
    computer.lets_in(&mut phone, cloud, person);
    computer.until(|s| s.devices.len() == 2);
    (computer, phone, person)
}

/// The relay's side of one connection, which says what a test tells it to.
struct Line(tungstenite::WebSocket<TcpStream>);

impl Line {
    fn say(&mut self, message: Value) {
        self.0.send(message.to_string().into()).unwrap();
    }

    /// The list as the relay has it.
    fn list(&mut self, list: &List) {
        self.say(json!({ "type": "list", "entries": values(list.entries()), "online": [] }));
    }

    fn done(&mut self, message: &Value) {
        self.say(json!({ "type": "done", "id": message["id"] }));
    }

    fn conflict(&mut self, message: &Value) {
        self.say(
            json!({ "type": "error", "id": message["id"], "code": "conflict", "message": "" }),
        );
    }

    /// The next message, which is of this type.
    #[track_caller]
    fn hears(&mut self, kind: &str) -> Value {
        let message: Value = loop {
            let message = self.0.read().unwrap();
            if message.is_text() && message.to_text().unwrap() != "ping" {
                break serde_json::from_str(message.to_text().unwrap()).unwrap();
            }
        };
        assert_eq!(message["type"], kind, "{message}");
        message
    }
}

/// A relay with one device, whose connections a test answers itself.
struct Script(TcpListener);

impl Script {
    /// The computer of the fixtures, with their list.
    fn new() -> (Self, Globe) {
        Self::with_device(Kind::Computer, "computer")
    }

    fn with_device(kind: Kind, device: &str) -> (Self, Globe) {
        let (script, relay) = Self::alone();
        let mut globe = Globe::new(None, Kind::Computer, "Test computer", "#!/bin/sh\n");
        let folder = globe.folder.join("connect");
        let (account, who) = ("account".into(), "octocat".into());
        let keys = testing::known(device).keys;
        Members::join(&folder, keys, account, who, testing::household()).unwrap();
        globe.again(relay, kind);
        (script, globe)
    }

    fn alone() -> (Self, Arc<Relay>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        (Self(listener), Arc::new(Relay::at(&address).unwrap()))
    }

    /// The next connection.
    fn line(&self) -> Line {
        let (stream, _) = self.0.accept().unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        Line(tungstenite::accept(stream).unwrap())
    }
}

/// `list` with one more entry, and that entry.
fn and_then(list: &List, change: Change, by: &str) -> (List, Value) {
    let mut next = list.clone();
    testing::extend(&mut next, &change, &testing::known(by));
    let entry = values(next.entries()).pop().unwrap();
    (next, entry)
}

fn removed(message: &Value) -> Value {
    let body = message["entry"]["body"].as_str().unwrap();
    serde_json::from_str::<Value>(body).unwrap()["remove"].take()
}

#[test]
fn whoever_a_device_lets_in_at_the_last_moment_goes_in_the_same_entry() {
    let (script, mut globe) = Script::new();
    let id = |name| testing::known(name).device.id;
    let list = testing::household();
    let mut line = script.line();
    line.list(&list);
    let entries = globe.until(|s| s.state == State::On).entries;
    let devices = vec![id("phone"), id("server")];
    globe.connect.ask(Ask::Remove { devices, entries });
    let first = line.hears("append");
    assert_eq!(removed(&first), json!([id("phone"), id("server")]));
    // The relay let the phone sign first.
    let (_, entry) = and_then(&list, Change::Add(testing::known("tablet").device), "phone");
    line.say(json!({ "type": "entry", "entry": entry }));
    line.conflict(&first);
    let second = line.hears("append");
    let all = json!([id("phone"), id("server"), id("tablet")]);
    assert_eq!(removed(&second), all);
    line.done(&second);
    let status = globe.until(|s| s.devices.len() == 1);
    assert_eq!(status.notice, None);
}

#[test]
fn a_relay_that_says_no_or_nothing_never_gets_two_entries_for_one_place() {
    let (script, mut globe) = Script::new();
    let id = |name| testing::known(name).device.id;
    let list = testing::household();
    let mut line = script.line();
    line.list(&list);
    globe.until(|s| s.state == State::On);
    globe.connect.ask(remove(id("phone")));
    let first = line.hears("append");
    // Its word alone is no reason to try again.
    line.conflict(&first);
    globe.until(|s| notice(s, "your other devices don’t know it yet"));
    // Something else is wanted. The same entry goes first.
    globe.connect.ask(remove(id("server")));
    assert_eq!(line.hears("append")["entry"], first["entry"]);
    drop(line);
    // After a lost connection, and after a restart.
    let mut line = script.line();
    line.list(&list);
    assert_eq!(line.hears("append")["entry"], first["entry"]);
    let relay = Relay::at(&format!("http://{}", script.0.local_addr().unwrap()));
    globe.again(Arc::new(relay.unwrap()), Kind::Computer);
    let mut line = script.line();
    line.list(&list);
    let again = line.hears("append");
    assert_eq!(again["entry"], first["entry"]);
    line.done(&again);
    let next = line.hears("append");
    assert_eq!(removed(&next), json!([id("server")]));
    line.done(&next);
    globe.until(|s| s.devices.len() == 1);
}

#[test]
fn a_device_that_is_added_late_is_said() {
    let (script, mut globe) = Script::new();
    let list = testing::household();
    let mut line = script.line();
    line.list(&list);
    globe.until(|s| s.state == State::On);
    globe.connect.shutdown();
    // The connection broke right after the approval.
    let add = Change::Add(testing::known("tablet").device);
    let signed = globe.members().next_entry(Some(&add), 5).unwrap();
    assert!(signed.is_some());
    let relay = Relay::at(&format!("http://{}", script.0.local_addr().unwrap()));
    globe.again(Arc::new(relay.unwrap()), Kind::Computer);
    let mut line = script.line();
    line.list(&list);
    let first = line.hears("append");
    line.conflict(&first);
    globe.until(|s| notice(s, "it may still be added later"));
    drop(line);
    let mut line = script.line();
    line.list(&list);
    let again = line.hears("append");
    assert_eq!(again["entry"], first["entry"]);
    line.done(&again);
    let status = globe.until(|s| notice(s, "was added to your devices"));
    assert!(names(&status).contains(&"Test tablet"));
}

#[test]
fn leaving_waits_for_the_answer_to_its_last_try() {
    let (script, mut globe) = Script::new();
    let mut list = testing::household();
    let mut line = script.line();
    line.list(&list);
    globe.until(|s| s.state == State::On);
    globe.connect.ask(Ask::Leave);
    let mut line = script.line();
    line.list(&list);
    // Others are faster, again and again.
    let (add, tablet) = (Change::Add, testing::known("tablet").device);
    let gone = Change::Remove(vec![tablet.id.clone()]);
    let server = Change::Remove(vec![testing::known("server").device.id]);
    let more = Keys::new().unwrap();
    let more = Listed {
        id: more.id().into(),
        channel: more.channel().into(),
        ..tablet.clone()
    };
    for change in [add(tablet), gone, server, add(more)] {
        let sent = line.hears("append");
        let entry;
        (list, entry) = and_then(&list, change, "phone");
        line.say(json!({ "type": "entry", "entry": entry }));
        line.conflict(&sent);
    }
    let last = line.hears("append");
    assert_eq!(
        removed(&last),
        json!([testing::known("computer").device.id])
    );
    line.done(&last);
    let status = globe.until(|s| s.state == State::SignedOut);
    assert_eq!(status.notice, None, "the others know it");
}

#[test]
fn leaving_takes_along_what_still_waited() {
    let (script, mut globe) = Script::new();
    let id = |name| testing::known(name).device.id;
    let list = testing::household();
    let mut line = script.line();
    line.list(&list);
    globe.until(|s| s.state == State::On);
    globe.connect.shutdown();
    // An approval that got no answer, and a removal behind it.
    let members = globe.members();
    let add = Change::Add(testing::known("tablet").device);
    assert!(members.next_entry(Some(&add), 5).unwrap().is_some());
    members.remove(&id("server"));
    let relay = Relay::at(&format!("http://{}", script.0.local_addr().unwrap()));
    globe.again(Arc::new(relay.unwrap()), Kind::Computer);
    let mut line = script.line();
    line.list(&list);
    let first = line.hears("append");
    globe.connect.ask(Ask::Leave);
    let mut line = script.line();
    line.list(&list);
    let again = line.hears("append");
    assert_eq!(again["entry"], first["entry"]);
    line.done(&again);
    let last = line.hears("append");
    let all = json!([id("computer"), id("server"), id("tablet")]);
    assert_eq!(removed(&last), all);
    line.done(&last);
    let status = globe.until(|s| s.state == State::SignedOut);
    assert_eq!(status.notice, None, "the others know it");
}

#[test]
fn a_computer_or_server_that_saw_two_lists_stays_stopped_until_it_leaves() {
    for (kind, device) in [(Kind::Computer, "computer"), (Kind::Server, "server")] {
        let (script, mut globe) = Script::with_device(kind, device);
        let stopped = |s: &Status| {
            matches!(
                &s.state,
                State::Trouble {
                    fix: Fix::JoinAgain,
                    ..
                }
            )
        };
        let list = testing::household();
        let (one, _) = and_then(&list, Change::Add(testing::known("tablet").device), "phone");
        let (two, _) = and_then(
            &list,
            Change::Remove(vec![testing::known("phone").device.id]),
            "computer",
        );
        let mut line = script.line();
        line.list(&one);
        globe.until(|s| s.state == State::On && s.devices.len() == 4);
        line.list(&two);
        globe.until(stopped);

        let relay = Relay::at(&format!("http://{}", script.0.local_addr().unwrap()));
        globe.again(Arc::new(relay.unwrap()), kind);
        globe.until(stopped);
        globe.connect.ask(Ask::Switch(false));
        let off = globe.until(|s| s.state == State::Off);
        assert!(notice(&off, "Two different device lists"));
        globe.connect.ask(Ask::Switch(true));
        globe.until(stopped);
        assert!(!globe.members().serves());

        globe.connect.ask(Ask::Leave);
        globe.until(|s| s.state == State::SignedOut);
        assert!(!globe.folder.join("connect/device.json").exists());

        // Restarting, switching back on and leaving did not call the relay.
        script.0.set_nonblocking(true).unwrap();
        assert!(script.0.accept().is_err());
    }
}

#[test]
fn an_account_is_deleted_once_however_often_it_is_asked() {
    let (script, mut globe) = Script::new();
    let mut line = script.line();
    line.list(&testing::household());
    globe.until(|s| s.state == State::On);
    globe.connect.ask(Ask::DeleteAccount);
    globe.connect.ask(Ask::DeleteAccount);
    let first = line.hears("delete_account");
    // It is done with both before the answer comes.
    globe.connect.ask(Ask::Refuse(1));
    line.hears("refuse");
    line.done(&first);
    line.say(json!({ "type": "gone" }));
    globe.until(|s| s.state == State::SignedOut);
    assert!(!globe.folder.join("connect/device.json").exists());
}

#[test]
fn a_clock_that_is_a_day_wrong_is_said_and_not_put_right() {
    use std::io::Read;
    let (script, mut globe) = Script::new();
    let (mut stream, _) = script.0.accept().unwrap();
    let _ = stream.read(&mut [0; 4096]).unwrap();
    let theirs = relay::now() + 25 * 3_600_000;
    let body = json!({ "code": "clock", "message": "", "now": theirs });
    write!(stream, "HTTP/1.1 401 Unauthorized\r\n\r\n{body}").unwrap();
    drop(stream);
    let clock =
        |s: &Status| matches!(&s.state, State::Trouble { why, .. } if why.contains("clock"));
    globe.until(clock);
}

#[test]
fn a_relay_for_others_is_said_before_and_after_joining() {
    use std::io::Read;
    let refuse = |script: &Script| {
        let (mut stream, _) = script.0.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]).unwrap();
        let body = json!({ "code": "not_invited", "message": "" });
        write!(stream, "HTTP/1.1 403 Forbidden\r\n\r\n{body}").unwrap();
    };
    let (script, mut globe) = Script::new();
    refuse(&script);
    let said =
        |s: &Status| matches!(&s.state, State::Trouble { why, .. } if why.contains("may not use"));
    globe.until(said);

    let (script, relay) = Script::alone();
    let mut globe = Globe::new(Some(relay), Kind::Computer, "Test computer", "#!/bin/sh\n");
    globe.connect.ask(Ask::SignIn);
    refuse(&script);
    globe.until(|s| s.state == State::SignedOut && notice(s, "may not use"));
}

#[test]
fn joining_sends_the_same_first_entry_again_and_says_when_too_many_asked() {
    let (script, relay) = Script::alone();
    let mut globe = Globe::new(Some(relay), Kind::Computer, "Test computer", "#!/bin/sh\n");
    globe.connect.ask(Ask::SignIn);
    let hello = |entries: Vec<Value>| {
        let account = "A".repeat(43);
        json!({ "type": "hello", "account": account, "who": "octocat", "entries": entries })
    };
    let mut line = script.line();
    line.say(hello(Vec::new()));
    let first = line.hears("append");
    drop(line);
    let mut line = script.line();
    line.say(hello(Vec::new()));
    assert_eq!(line.hears("append")["entry"], first["entry"]);
    drop(line);
    let mut line = script.line();
    line.say(hello(values(testing::household().entries())));
    line.hears("join");
    line.say(json!({ "type": "error", "code": "too_many", "message": "" }));
    globe.until(|s| s.state == State::SignedOut && notice(s, "Too many requests to join"));
}

/// One test after the other, since each one runs several agents and devices.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|failed| failed.into_inner())
}

#[test]
fn without_a_relay_it_says_so_and_does_nothing() {
    let mut globe = Globe::new(None, Kind::Computer, "Test computer", "#!/bin/sh\n");
    globe.until(|s| s.state == State::NotSetUp);
    for ask in [Ask::SignIn, Ask::Switch(true), Ask::Leave, Ask::Report] {
        globe.connect.ask(ask);
    }
    let status = globe.told.recv_timeout(PATIENCE).unwrap();
    assert_eq!(status, Status::default());
    assert!(!globe.connect.on());
}

#[test]
fn without_a_way_to_the_relay_it_goes_on_trying_and_leaving_still_deletes_the_keys() {
    use globe_connect::testing::{household, known};
    let nobody = Arc::new(Relay::at("http://127.0.0.1:9").unwrap());
    let mut globe = Globe::new(None, Kind::Computer, "Test computer", "#!/bin/sh\n");
    let folder = globe.folder.join("connect");
    let (account, who) = ("account".into(), "octocat".into());
    Members::join(&folder, known("computer").keys, account, who, household()).unwrap();
    globe.again(nobody.clone(), Kind::Computer);
    let away = |s: &Status| matches!(&s.state, State::Trouble { fix: Fix::Wait, .. });
    let status = globe.until(away);
    assert!(globe.connect.on());
    assert_eq!(status.who.as_deref(), Some("octocat"));
    assert_eq!(
        names(&status),
        ["Test phone", "Test computer", "Test server"]
    );

    globe.connect.ask(Ask::Switch(false));
    assert!(!globe.connect.on());
    globe.until(|s| s.state == State::Off);
    globe.connect.ask(remove(known("phone").keys.id()));
    globe.until(|s| s.devices.iter().any(|d| d.removing));
    // Both hold after a restart.
    globe.again(nobody, Kind::Computer);
    let status = globe.until(|s| s.state == State::Off);
    assert!(status.devices[0].removing);
    globe.connect.ask(Ask::Switch(true));
    globe.until(away);

    globe.connect.ask(Ask::Leave);
    let status = globe.until(|s| s.state == State::SignedOut);
    assert!(notice(&status, "Remove it on one of them"), "{status:?}");
    assert!(status.devices.is_empty());
    assert!(!globe.connect.on() && !folder.join("device.json").exists());
}

#[test]
fn after_a_bug_it_starts_again_by_itself() {
    let computer = Computer::new("#!/bin/sh\n");
    let folder = computer.folder().join("data");
    let relay = Arc::new(Relay::at("http://127.0.0.1:9").unwrap());
    let setup = Setup {
        folder,
        kind: Kind::Computer,
        name: "Test computer".into(),
        relay: Some(relay),
        connections: Connections::default(),
        boards: None,
        alerts: None,
    };
    let (tell, told) = mpsc::channel();
    let bug = AtomicBool::new(true);
    let connect = Connect::start(computer.engine.clone(), setup, move |status| {
        let _ = tell.send(status.state.clone());
        assert!(!bug.swap(false, Ordering::Relaxed), "a bug");
    });
    let next = || told.recv_timeout(PATIENCE).unwrap();
    assert_eq!(next(), State::SignedOut);
    assert!(matches!(next(), State::Trouble { fix: Fix::Wait, .. }));
    assert_eq!(next(), State::SignedOut);
    connect.shutdown();
}

#[test]
fn a_file_that_cannot_be_read_is_said_and_kept() {
    let nobody = Arc::new(Relay::at("http://127.0.0.1:9").unwrap());
    let mut globe = Globe::new(None, Kind::Computer, "Test computer", "#!/bin/sh\n");
    let folder = globe.folder.join("connect");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("device.json"), "half").unwrap();
    globe.again(nobody, Kind::Computer);
    let status = globe.until(|s| s.state == State::SignedOut);
    assert!(notice(&status, "Sign in again"), "{status:?}");
    assert_eq!(
        fs::read_to_string(folder.join("device.json")).unwrap(),
        "half"
    );
}

#[test]
fn a_server_cannot_reuse_a_desktop_membership() {
    let (script, mut server) = Script::with_device(Kind::Server, "computer");
    let status = server.until(|s| s.state == State::SignedOut);
    assert!(notice(&status, "does not match this installation"));
    assert!(status.devices.is_empty());
    assert!(!server.connect.on());
    assert!(server.folder.join("connect/device.json").exists());
    script.0.set_nonblocking(true).unwrap();
    assert!(script.0.accept().is_err());
}

#[test]
fn a_link_to_another_profile_cannot_resume_or_replace_its_membership() {
    use std::os::unix::fs::symlink;
    let (script, relay) = Script::alone();
    let mut globe = Globe::new(None, Kind::Computer, "Test computer", "#!/bin/sh\n");
    let original = testing::Kept::new(testing::known("computer"), testing::household());
    let credentials = original.folder.path().join("device.json");
    let before = fs::read(&credentials).unwrap();
    fs::create_dir_all(&globe.folder).unwrap();
    symlink(original.folder.path(), globe.folder.join("connect")).unwrap();
    globe.again(relay, Kind::Computer);
    let status = globe.until(|s| s.state == State::SignedOut);
    assert!(notice(&status, "Sign in again"));
    globe.connect.ask(Ask::SignIn);
    globe.until(|s| notice(s, "private Connect folder"));
    assert!(!globe.connect.on());
    assert!(fs::read(&credentials).unwrap() == before);
    script.0.set_nonblocking(true).unwrap();
    assert!(script.0.accept().is_err());
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_second_device_joins_and_works_with_a_thread() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let (mut computer, mut phone, _) = pair(cloud, &replay(TEXT, &[]));
    assert_eq!(names(&computer.last), ["Test computer", "Test phone"]);
    let status = phone.until(|s| s.devices.len() == 2 && s.devices[0].online);
    let this = status.devices.iter().find(|d| d.this).unwrap();
    assert_eq!(this.added_by.as_deref(), Some("Test computer"));
    assert_eq!(
        computer.last.devices[0].let_in,
        std::slice::from_ref(&this.id)
    );
    assert!(status.who.is_some());

    let mut app = phone.opens(&computer.id(), cloud).unwrap();
    assert_eq!(app.hello["host"]["name"], "Test computer");
    computer.until(|s| s.devices[1].connected);
    let thread = computer.computer.thread().id().to_owned();
    let mut watched = app.watch_thread(&thread, None);
    app.result("send_prompt", prompt(&thread, "What is a git worktree?"));
    watched.until(&mut app, |w| w.finished(1) && w.status["state"] == "done");
    assert!(watched.text().starts_with("A git worktree is a feature"));

    // Off closes everything before it returns, and on brings it back.
    computer.connect.ask(Ask::Switch(false));
    assert_eq!(app.farewell(), None);
    computer.until(|s| s.state == State::Off);
    phone.until(|s| !s.devices[0].online);
    assert_eq!(phone.opens(&computer.id(), cloud).err(), Some(Broken::Lost));
    computer.connect.ask(Ask::Switch(true));
    phone.until(|s| s.devices[0].online);
    let mut app = phone.opens(&computer.id(), cloud).unwrap();
    assert_eq!(app.result("ping", Value::Null)["kind"], "done");
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_removal_cuts_the_device_off_in_the_middle_of_a_turn() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let (mut computer, mut phone, _) = pair(cloud, &replay(ALLOW, &[]));
    let mut app = phone.opens(&computer.id(), cloud).unwrap();
    let thread = computer.computer.thread().id().to_owned();
    let mut watched = app.watch_thread(&thread, None);
    app.result("send_prompt", prompt(&thread, "Create a file"));
    let request = watched.request(&mut app);
    let kept = phone.members();

    computer.connect.ask(remove(phone.id()));
    app.farewell();
    let allow = json!({"thread": thread, "request": request["id"], "answer": {"kind": "allow"}});
    app.send("answer", allow);
    computer.until(|s| s.devices.len() == 1);
    // The phone hears it, and forgets its keys.
    let status = phone.until(|s| s.state == State::SignedOut);
    assert!(notice(&status, "removed"), "{status:?}");
    assert!(!phone.folder.join("connect/device.json").exists());
    // With a copy of them it gets nowhere.
    let relay = cloud.relay();
    let refused = block_on(globe_connect::open(&relay, &kept, &computer.id())).err();
    assert_eq!(refused, Some(Broken::Lost));
    // The question still waits for an answer.
    let status = computer.computer.engine.thread(&thread).unwrap();
    assert!(status.read(|t| t.busy()));
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn it_comes_back_when_the_relay_does() {
    let _turn = turn();
    let cloud = Cloud::start();
    let (mut computer, mut phone, _) = pair(&cloud, &replay(TEXT, &[]));
    let mut app = phone.opens(&computer.id(), &cloud).unwrap();
    cloud.tell("kill");
    assert_eq!(app.farewell(), None);
    let away = |s: &Status| matches!(&s.state, State::Trouble { fix: Fix::Wait, .. });
    computer.until(away);
    computer.until(|s| s.devices.iter().all(|d| !d.connected && !d.online));
    // A removal made meanwhile holds here at once and reaches the relay later.
    computer.connect.ask(remove(phone.id()));
    computer.until(|s| s.devices[1].removing);
    cloud.tell("start");
    computer.connect.ask(Ask::Retry);
    computer.until(|s| s.state == State::On && s.devices.len() == 1);
    phone.connect.ask(Ask::Retry);
    // The relay lets it in no more, so it can't hear why.
    phone.until(|s| {
        s.state == State::SignedOut
            || matches!(
                &s.state,
                State::Trouble {
                    fix: Fix::JoinAgain,
                    ..
                }
            )
    });
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_computer_that_was_off_hears_of_a_removal() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let (mut computer, mut phone, person) = pair(cloud, &replay(TEXT, &[]));
    let mut tablet = globe(cloud, Kind::Phone, "Test tablet");
    phone.lets_in(&mut tablet, cloud, person);
    computer.until(|s| s.devices.len() == 3);
    let (kept, id) = (tablet.members(), computer.id());
    computer.connect.shutdown();
    phone.until(|s| !s.devices[0].online);
    phone.connect.ask(remove(tablet.id()));
    phone.until(|s| s.devices.len() == 2);

    computer.again(cloud.relay(), Kind::Computer);
    computer.until(|s| s.state == State::On && s.devices.len() == 2);
    let relay = cloud.relay();
    assert!(block_on(globe_connect::open(&relay, &kept, &id)).is_err());
    assert!(phone.opens(&id, cloud).is_ok());
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn joining_ends_when_somebody_says_no() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let (mut computer, _phone, person) = pair(cloud, &replay(TEXT, &[]));

    let mut other = globe(cloud, Kind::Computer, "Other computer");
    other.sign_in(cloud, person);
    other.until(|s| s.state == State::Waiting);
    let (join, code) = computer.open();
    let (_, shown, by) = other.compare();
    assert_eq!((shown, by.as_deref()), (code, Some("Test computer")));
    computer.connect.ask(Ask::Refuse(join));
    let status = other.until(|s| s.state == State::SignedOut);
    assert!(notice(&status, "refused"), "{status:?}");
    computer.until(|s| s.requests.is_empty());

    // The codes differ, although the other side has approved.
    other.sign_in(cloud, person);
    let (join, _) = computer.open();
    let (round, ..) = other.compare();
    computer.connect.ask(Ask::Approve(join));
    other.until(|s| matches!(s.state, State::Compare { approved: true, .. }));
    computer.until(|s| s.requests.iter().any(|one| one.approved));
    // An answer about another code is no answer.
    other.connect.ask(Ask::CodesMatch(round + 1));
    other.connect.ask(Ask::CodesDiffer);
    let status = other.until(|s| s.state == State::SignedOut);
    assert!(notice(&status, "remove it there"), "{status:?}");
    assert!(!other.connect.on() && !other.folder.join("connect").exists());

    computer
        .connect
        .ask(remove(computer.last.requests[0].device.clone()));
    computer.until(|s| s.requests.is_empty() && s.devices.len() == 2);

    // Giving up takes the request away.
    other.sign_in(cloud, person);
    computer.until(|s| !s.requests.is_empty());
    other.connect.ask(Ask::Cancel);
    other.until(|s| s.state == State::SignedOut && s.notice.is_none());
    computer.until(|s| s.requests.is_empty());
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_server_joins_but_starts_nothing_and_approves_nobody() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let mut server = globe(cloud, Kind::Server, "Test server");
    server.sign_in(cloud, person());
    let status = server.until(|s| s.state == State::SignedOut);
    assert!(
        notice(&status, "phone or your computer first"),
        "{status:?}"
    );

    let (mut computer, phone, person) = pair(cloud, &replay(TEXT, &[]));
    computer.lets_in(&mut server, cloud, person);
    server.until(|s| s.devices.len() == 3);
    server.connect.ask(remove(phone.id()));
    let status = server.until(|s| s.notice.is_some());
    assert!(!status.devices.iter().any(|d| d.removing));
    phone.opens(&server.id(), cloud).unwrap();
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn leaving_deleting_and_starting_again_reach_every_device() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let (mut computer, mut phone, person) = pair(cloud, &replay(TEXT, &[]));
    phone.connect.ask(Ask::Leave);
    let status = phone.until(|s| s.state == State::SignedOut);
    assert_eq!(status.notice, None);
    computer.until(|s| s.devices.len() == 1);

    // Nobody is there to approve, so the phone starts again.
    phone.sign_in(cloud, person);
    phone.until(|s| s.state == State::Waiting);
    phone.connect.ask(Ask::StartAgain);
    phone.until(|s| s.state == State::On && s.devices.len() == 1);
    let lost = |s: &Status| {
        matches!(
            &s.state,
            State::Trouble {
                fix: Fix::JoinAgain,
                ..
            }
        )
    };
    computer.until(lost);

    // The computer joins again, with new keys.
    let old = computer.id();
    phone.lets_in(&mut computer, cloud, person);
    assert_ne!(computer.id(), old);

    computer.connect.ask(Ask::DeleteAccount);
    let status = computer.until(|s| s.state == State::SignedOut);
    assert_eq!(status.notice, None);
    phone.until(lost);
}

/// The host process of the test below. Does nothing when run as a test.
#[test]
fn host_process() {
    let Some(data) = env::var_os(DATA) else {
        return;
    };
    let _ = globe_host::run(globe_host::Options {
        data: data.into(),
        build: "test".into(),
        idle: Duration::from_millis(500),
        program: None,
        tailscale: "/no-tailscale".into(),
        shown: None,
    });
}

/// Ends with the test, whatever happens.
struct Host(Child);

impl Host {
    fn start(data: &Path, relay: &str, trusts: &Path) -> Self {
        fs::create_dir_all(data).unwrap();
        let mut host = Command::new(env::current_exe().unwrap());
        host.args(["--exact", "host_process", "--test-threads=1"])
            .env(DATA, data)
            .env("GLOBE_RELAY", relay)
            .env("SSL_CERT_FILE", trusts)
            .stdout(Stdio::null());
        Self(host.spawn().unwrap())
    }

    /// The memory in KiB and the processor time that it has used.
    fn cost(&self) -> (u64, String) {
        let pid = self.0.id().to_string();
        let ps = Command::new("ps")
            .args(["-o", "rss=,time=", "-p", &pid])
            .output();
        let said = String::from_utf8(ps.unwrap().stdout).unwrap();
        let (memory, time) = said.trim().split_once(' ').unwrap();
        (memory.parse().unwrap(), time.trim().into())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `globe host` with no window, over TLS as with the relay that people use. With
/// `--nocapture` it prints what the host costs while nothing happens, for
/// `GLOBE_TEST_IDLE_SECONDS`.
#[test]
#[ignore = "needs Node, openssl and the relay's packages"]
fn a_host_without_a_window_stays_and_is_reached_over_tls() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let (computer, mut phone, _) = pair(cloud, "#!/bin/sh\n");
    computer.connect.shutdown();
    let id = computer.id();
    let reached = |s: &Status| s.devices.iter().any(|d| d.id == id && d.online);
    phone.until(|s| !reached(s));

    let pem = computer.computer.folder().join("relay.pem");
    let pem = pem.to_str().unwrap();
    let made = Command::new("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
        ])
        .args(["-subj", "/CN=localhost", "-config", "/dev/stdin"])
        .args(["-extensions", "x", "-keyout", pem, "-out"])
        .arg(format!("{pem}.crt"))
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut openssl| {
            let config = "[req]\ndistinguished_name=n\n[n]\n[x]\nsubjectAltName=DNS:localhost\n";
            openssl.stdin.take().unwrap().write_all(config.as_bytes())?;
            openssl.wait()
        });
    assert!(made.unwrap().success());
    let certificate = fs::read(format!("{pem}.crt")).unwrap();
    let key = fs::read(pem).unwrap();
    fs::write(pem, [key, certificate].concat()).unwrap();
    let relay = cloud.tell(&format!("tls {pem}"));

    // Nobody else's certificate will do.
    let empty = computer.computer.folder().join("none.crt");
    fs::write(&empty, "").unwrap();
    let host = Host::start(&computer.folder, &relay, &empty);
    std::thread::sleep(Duration::from_secs(5));
    assert!(phone.told.try_iter().all(|s| !reached(&s)));
    drop(host);

    let mut host = Host::start(&computer.folder, &relay, Path::new(&format!("{pem}.crt")));
    phone.until(reached);
    assert!(phone.opens(&id, cloud).is_ok());

    let seconds = env::var("GLOBE_TEST_IDLE_SECONDS").map_or(3, |s| s.parse().unwrap());
    let before = host.cost();
    std::thread::sleep(Duration::from_secs(seconds));
    println!(
        "IDLE seconds={seconds} before={before:?} after={:?}",
        host.cost()
    );
    assert!(host.0.try_wait().unwrap().is_none(), "the host ended");
}

/// The phone app's own code, in Node.
#[test]
#[ignore = "needs Node and the relay's packages"]
fn the_phone_app_joins_prompts_and_is_removed() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let script = replay(TEXT, &[]);
    let relay = Some(cloud.relay());
    let mut computer = Globe::new(relay, Kind::Computer, "Test computer", &script);
    let person = person();
    computer.sign_in(cloud, person);
    computer.until(|s| s.state == State::On);

    cloud.tell(&format!("phone-join {person}"));
    let (join, code) = computer.open();
    assert_eq!(cloud.tell("phone-code"), format!("{code} Test computer"));
    computer.connect.ask(Ask::Approve(join));
    cloud.tell("phone-joined");
    computer.let_go(join);
    let thread = computer.computer.thread().id().to_owned();
    let reply = cloud.tell(&format!("phone-prompt {thread}"));
    assert!(reply.contains("A git worktree is a feature"), "{reply}");

    // It opens again after the computer was switched off.
    computer.until(|s| s.devices[1].connected);
    computer.connect.ask(Ask::Switch(false));
    computer.until(|s| s.state == State::Off);
    computer.connect.ask(Ask::Switch(true));
    computer.until(|s| s.state == State::On && s.devices[1].connected);

    let phone = computer.last.devices[1].id.clone();
    computer.connect.ask(remove(phone));
    assert_eq!(cloud.tell("phone-gone"), "removed");
    computer.until(|s| s.devices.len() == 1);
}

/// Drive the public bridge as a v1 client. It owns neither the other
/// machine's engine nor a copy of that machine's project on disk.
struct Far(globe_host::Carrier);

impl Far {
    fn open(data: &Path, build: &str, device: &str) -> Self {
        let mut dial = globe_host::dial(data.into(), build.into(), device.into());
        Self(dial())
    }

    fn send(&self, op: &str, mut fields: Value) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        fields["op"] = op.into();
        fields["id"] = id.clone().into();
        self.0.outgoing.try_send(fields.to_string()).unwrap();
        id
    }

    #[track_caller]
    fn find(&self, wanted: impl Fn(&Value) -> bool) -> Value {
        within(async {
            while let Ok(text) = self.0.incoming.recv().await {
                let message = serde_json::from_str::<Value>(&text).unwrap();
                assert!(message.get("error").is_none(), "{message}");
                if wanted(&message) {
                    return message;
                }
            }
            panic!("the other computer closed the channel")
        })
        .expect("the other computer did not answer")
    }

    fn closed(&self) {
        within(async { while self.0.incoming.recv().await.is_ok() {} })
            .expect("the channel remained open");
    }

    fn ping(&self) {
        let id = self.send("ping", json!({}));
        let reply = self.find(|message| message["id"] == id);
        assert_eq!(reply["result"]["kind"], "done");
    }

    /// Starts a thread there with a prompt, and reads the reply as it comes.
    fn prompts(&self) {
        self.find(|m| m["type"] == "hello");
        let list = self.send("watch_threads", json!({}));
        let spaces = self.find(|m| m["type"] == "list" && m["watch"] == list);
        let space = &spaces["spaces"][0];
        let id = self.send("start_thread", json!({
            "space": space["id"], "text": "What is a git worktree?", "settings": common::settings(),
        }));
        let reply = self.find(|m| m["type"] == "reply" && m["id"] == id);
        assert_eq!(reply["result"]["kind"], "thread_started");
        let thread = &reply["result"]["thread"];
        let watch = self.send("watch_thread", json!({"thread": thread}));
        let mut seen = common::Watched::default();
        while !seen.finished(1) {
            seen.apply(&self.find(|m| m["watch"] == watch));
        }
        assert_eq!(seen.turns[0]["state"], "completed");
        assert!(
            seen.text().starts_with("A git worktree is a feature"),
            "{:?}",
            seen.turns
        );
    }
}

/// `None` if it takes too long.
fn within<T>(work: impl Future<Output = T>) -> Option<T> {
    use futures_lite::FutureExt;
    block_on(async { Some(work.await) }.or(async {
        async_io::Timer::after(PATIENCE).await;
        None
    }))
}

/// A window linked to the host of `data`.
fn window(data: &Path) -> Engine {
    let window = Engine::linked(None);
    let deadline = Instant::now() + PATIENCE;
    while !globe_host::connect(data).is_ok_and(|to| window.connect(to, "test").is_ok()) {
        assert!(Instant::now() < deadline, "no host");
        std::thread::sleep(Duration::from_millis(10));
    }
    wait_for_switch(&window, true);
    window
}

fn wait_for_switch(window: &Engine, on: bool) {
    let feed = window.feed();
    ask(window, Ask::Report);
    within(async {
        while let Ok(event) = feed.recv().await {
            if let Feed::Host(value) = event
                && let Ok(globe_host::Say::Connect(status)) = serde_json::from_value(value)
                && !status.devices.is_empty()
                && (status.state != State::Off) == on
            {
                return;
            }
        }
        panic!("the window lost its host")
    })
    .expect("the host did not report the device list");
}

fn ask(window: &Engine, ask: Ask) {
    let ask = globe_host::Asked::Connect(ask);
    window.ask_host(serde_json::to_value(ask).unwrap());
}

/// The relay here only joins streams. The next test has the real one.
#[test]
fn a_window_works_with_a_thread_of_another_computer_through_its_host() {
    let _turn = turn();
    let streams = testing::Streams::default();
    let there = Computer::new(&replay(TEXT, &[]));
    let members = testing::Kept::new(testing::known("server"), testing::household()).members;
    let device = members.id().to_owned();
    let channels = Channels::new(
        there.engine.clone(),
        &there.folder(),
        "Test server".into(),
        Connections::default(),
        None,
        Arc::new(streams.relay()),
        members,
    )
    .unwrap();
    let opened = streams.opened.clone();
    std::thread::spawn(move || {
        // It also gets the connection that the host keeps to the relay, which
        // proves nothing here and is let go.
        while let Ok(stream) = opened.recv_blocking() {
            channels.answer(stream);
        }
    });

    let here = tempfile::tempdir().unwrap();
    let data = here.path().join("data");
    let (account, who) = ("account".into(), "octocat".into());
    let keys = testing::known("computer").keys;
    let list = testing::household();
    Members::join(&data.join("connect"), keys, account, who, list).unwrap();
    let origin = streams.origin();
    let host = Host::start(&data, &origin, Path::new("/dev/null"));

    let first = window(&data);
    let far = Far::open(&data, "test", &device);
    far.prompts();
    // Another build gets nothing.
    let other = Far::open(&data, "other", &device);
    assert!(within(other.0.incoming.recv()).unwrap().is_err());

    // It is no window, so the window of the host can go and another one come.
    first.leave(globe_engine::engine::Left::Bye);
    let second = window(&data);
    far.ping();

    ask(&second, Ask::Switch(false));
    wait_for_switch(&second, false);
    far.closed();
    let refused = Far::open(&data, "test", &device);
    assert!(within(refused.0.incoming.recv()).unwrap().is_err());
    ask(&second, Ask::Switch(true));
    wait_for_switch(&second, true);
    let back = Far::open(&data, "test", &device);
    back.find(|m| m["type"] == "hello");
    back.ping();
    drop(host);
    back.closed();
}

#[test]
fn a_host_that_knows_no_other_computers_closes_at_once() {
    let data = tempfile::tempdir().unwrap();
    let socket = globe_host::socket_path(data.path()).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        // As every host was served before there was another way in.
        let engine = Engine::new(None);
        for stream in listener.incoming().flatten() {
            let _ = engine.serve(stream, "test");
        }
    });
    let mut dial = globe_host::dial(data.path().into(), "test".into(), "device".into());
    let asked = Instant::now();
    let carrier = dial();
    assert!(within(carrier.incoming.recv()).unwrap().is_err());
    // It gives a window two seconds to say hello.
    assert!(asked.elapsed() < Duration::from_secs(1));
    // And with no host at all.
    let mut dial = globe_host::dial("/no-such-folder".into(), "test".into(), "device".into());
    assert!(within(dial().incoming.recv()).unwrap().is_err());
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_window_opens_a_computer_over_the_real_relay() {
    let _turn = turn();
    let cloud = Cloud::shared();
    let (mut there, mut here, _) = {
        let person = person();
        let relay = Some(cloud.relay());
        let script = replay(TEXT, &[]);
        let mut there = Globe::new(relay, Kind::Computer, "Test computer", &script);
        there.sign_in(cloud, person);
        there.until(|s| s.state == State::On);
        let mut here = globe(cloud, Kind::Computer, "Other computer");
        there.lets_in(&mut here, cloud, person);
        (there, here, person)
    };
    here.until(|s| s.devices.len() == 2);
    let (device, this) = (there.id(), here.id());
    here.connect.shutdown();
    let host = Host::start(&here.folder, &cloud.origin, Path::new("/dev/null"));
    let window = window(&here.folder);
    let far = Far::open(&here.folder, "test", &device);
    far.prompts();
    let connected = |s: &Status| s.devices.iter().any(|d| d.id == this && d.connected);
    there.until(connected);

    // The other one cuts it off, and there it is gone at once.
    there.connect.ask(remove(this.clone()));
    far.closed();
    there.until(|s| s.devices.len() == 1);
    drop((window, host));
}
