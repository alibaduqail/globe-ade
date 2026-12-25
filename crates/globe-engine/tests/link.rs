//! A window linked to an engine that owns the threads, over real sockets, with
//! fake CLIs.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use async_channel::Receiver;
use common::{HALF, offering, replay, talker};
use globe_core::{
    runtime::{Permissions, Update},
    session::Event,
};
use globe_engine::{
    archive::Worker,
    engine::{
        Accepted, Engine, Feed, Left, LinkError, Notice, Settings, Space, Status, ThreadHandle,
    },
    history::{History, Record},
    models::Model,
    thread::{Action, Done, Reply, State, Thread},
};
use std::{
    fs,
    io::Write,
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::Instant,
};

const ALLOW: &str = include_str!("../../../fixtures/claude-code/permission-allow.jsonl");
const BUILD: &str = "test";

/// The engine's side: temporary folders and a fake CLI.
struct Host {
    engine: Engine,
    dir: tempfile::TempDir,
}

impl Host {
    /// Over a CLI that runs `script`, or one that talks when there is none.
    fn new(script: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("project")).unwrap();
        let talk = talker(&Self::project_of(dir.path()));
        globe_testing::script(&dir.path().join("replay"), script.unwrap_or(&talk));
        let engine = Self::engine(dir.path());
        engine.loaded(&Self::project_of(dir.path()));
        Self { engine, dir }
    }

    fn engine(dir: &Path) -> Engine {
        let engine = Engine::new(Some(Worker::start(dir.join("support"))));
        engine.use_program(dir.join("replay"));
        engine.set_spaces(vec![Self::space(dir)]);
        engine
    }

    fn space(dir: &Path) -> Space {
        Space {
            root: Self::project_of(dir),
            name: "project".into(),
            symbol: "P".into(),
            colors: (0, 0),
            model: Model::default(),
        }
    }

    fn project_of(dir: &Path) -> PathBuf {
        dir.join("project").canonicalize().unwrap()
    }

    fn project(&self) -> PathBuf {
        Self::project_of(self.dir.path())
    }

    fn history(&self) -> History {
        History::new(self.dir.path().join("support"))
    }

    fn saved(&self) -> Vec<Record> {
        self.history().load(&self.project()).unwrap()
    }

    /// Quits and starts again, with what was saved.
    fn restart(&mut self) {
        self.engine = Self::engine(self.dir.path());
        self.engine.load(&self.project(), Model::default()).unwrap();
    }

    fn release(&self, file: &str) {
        fs::write(self.project().join(file), "").unwrap();
    }

    /// Serves one window, over a socket of its own.
    fn serve(&self) -> (UnixStream, JoinHandle<Result<Left, LinkError>>) {
        let (near, far) = UnixStream::pair().unwrap();
        let engine = self.engine.clone();
        (near, thread::spawn(move || engine.serve(far, BUILD)))
    }
}

/// The window's side.
struct Window {
    engine: Engine,
    feed: Receiver<Feed>,
    /// The window's end of the socket, to cut the link under it.
    socket: UnixStream,
    serving: Option<JoinHandle<Result<Left, LinkError>>>,
}

impl Window {
    fn new(host: &Host) -> Self {
        let engine = Engine::linked(Some(Worker::read_only(host.dir.path().join("support"))));
        engine.set_spaces(vec![Host::space(host.dir.path())]);
        let feed = engine.feed();
        let (socket, serving) = host.serve();
        engine.connect(socket.try_clone().unwrap(), BUILD).unwrap();
        Self {
            engine,
            feed,
            socket,
            serving: Some(serving),
        }
    }

    fn relink(&mut self, host: &Host) {
        let (socket, serving) = host.serve();
        self.engine
            .connect(socket.try_clone().unwrap(), BUILD)
            .unwrap();
        self.socket = socket;
        self.serving = Some(serving);
    }

    /// Breaks the socket, as a crash would, and waits for both ends to notice.
    fn cut(&mut self) {
        self.socket.shutdown(Shutdown::Both).unwrap();
        self.gone();
    }

    fn gone(&mut self) {
        let _ = self.serving.take().unwrap().join().unwrap();
        while !matches!(self.feed.recv_blocking().unwrap(), Feed::Lost) {}
    }

    /// A new thread, as the window makes one.
    fn thread(&self, host: &Host) -> (ThreadHandle, ThreadHandle) {
        let record = Record::new(host.project());
        let copy = self.engine.adopt(record, Model::default());
        // Waits until the engine has the thread.
        copy.drain_saves();
        let owner = host.engine.thread(copy.id()).unwrap();
        (copy, owner)
    }
}

/// Follows a thread until `done`. A thread that a window holds is followed by
/// its copy: its own news goes to the window.
fn until(thread: &ThreadHandle, done: impl Fn(&Thread) -> bool) {
    let wake = thread.wake();
    while !thread.read(&done) {
        wake.recv_blocking().unwrap();
        thread.take_news();
    }
}

fn text(thread: &Thread) -> String {
    let session = &thread.record().session;
    format!("{:?}", session.turns())
}

fn done(thread: &Thread) -> bool {
    !thread.busy() && thread.state() == State::Done
}

/// Everything a window can see of a thread.
fn view(thread: &Thread) -> String {
    format!(
        "{:#?}",
        (
            serde_json::to_value(thread.record()).unwrap(),
            serde_json::to_value(&thread.record().session).unwrap(),
            thread.record().session.requests(),
            (
                thread.queue().prompts().collect::<Vec<_>>(),
                thread.queue().taken(),
                thread.queue().paused(),
                thread.queue().sending(),
            ),
            (thread.error(), thread.session_lost(), thread.save_error()),
            (thread.pending(), thread.stopping(), thread.agent()),
            (thread.preparing(), thread.state().label(), thread.busy()),
        )
    )
}

/// The copy and the thread it was made from agree, once what is on its way has
/// arrived.
#[track_caller]
fn same(copy: &ThreadHandle, owner: &ThreadHandle) {
    copy.drain_saves();
    assert_eq!(copy.read(view), owner.read(view));
}

#[test]
fn a_link_cut_while_ten_agents_stream_loses_and_repeats_nothing() {
    let host = Host::new(None);
    let mut window = Window::new(&host);
    let threads: Vec<_> = (0..10).map(|_| window.thread(&host)).collect();
    for (i, (copy, _)) in threads.iter().enumerate() {
        copy.desk(Action::Submit(format!("Prompt {i}"))).unwrap();
    }
    for (copy, _) in &threads {
        until(copy, |t| text(t).contains(HALF));
    }
    window.cut();
    host.release("go");
    window.relink(&host);
    for (i, (copy, owner)) in threads.iter().enumerate() {
        until(copy, done);
        same(copy, owner);
        let held = copy.read(text);
        assert_eq!(held.matches(HALF).count(), 1, "{held}");
        assert_eq!(held.matches(&format!("Prompt {i}\"")).count(), 1);
        assert_eq!(copy.read(|t| t.record().session.turns().len()), 1);
    }
    host.engine.shutdown();
    window.gone();
    let saved = host.saved();
    for (copy, _) in &threads {
        let copy = copy.record();
        let kept = saved.iter().find(|record| record.id == copy.id).unwrap();
        assert_eq!(kept.session.turns(), copy.session.turns());
    }
}

#[test]
fn a_window_that_stops_reading_is_dropped_and_holds_nothing_up() {
    let host = Host::new(None);
    host.release("go");
    let record = Record::new(host.project());
    let owner = host.engine.adopt(record, Model::default());
    let (mut socket, serving) = host.serve();
    let hello = serde_json::json!({"Hello": {"build": BUILD}});
    let hold = serde_json::json!({"Hold": {
        "id": owner.id(), "project": host.project(), "default_model": Model::default(),
        "has": {"All": null}, "wants": false, "record": null, "draft": null,
    }});
    writeln!(socket, "{hello}\n{hold}").unwrap();

    let phone = owner.watch(None).unwrap();
    let told = |wanted: &str| {
        let wanted = Some(wanted.to_owned());
        loop {
            let push = phone.pushes.recv_blocking().expect("still watched");
            if push.status.is_some_and(|s: Status| s.error == wanted) {
                return;
            }
        }
    };
    // Each is news for the window, far more than one may fall behind by.
    for i in 0..10_000 {
        let error = format!("error {i}");
        owner.feed([Update::Error(error.clone())]);
        told(&error);
    }
    let _ = serving.join().unwrap();

    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("Still here?".into())).unwrap();
    until(&copy, done);
    same(&copy, &owner);
}

#[test]
fn closing_a_thread_waits_for_nothing() {
    let host = Host::new(None);
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("Prompt".into())).unwrap();
    until(&copy, |t| text(t).contains(HALF));
    // The engine can't close a thread while it is being read, as when it is
    // busy with anything else.
    owner.read(|_| copy.close());
    while let Ok(heard) = window.feed.try_recv() {
        assert!(
            !matches!(heard, Feed::Lost),
            "the close waited, and gave up"
        );
    }
    copy.drain_saves();
    assert!(host.engine.thread(copy.id()).is_none());
    assert!(owner.read(|t| t.agent().is_none() && !t.busy()));
}

#[test]
fn news_from_before_a_change_does_not_undo_it() {
    let host = Host::new(None);
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let (other, busy) = window.thread(&host);
    let effort = |thread: &Thread| thread.record().effort.clone();
    // The engine stops at the busy thread, so it has not read what follows.
    busy.read(|_| {
        other.desk(Action::ClearError).unwrap();
        copy.desk(Action::SetEffort("high".into())).unwrap();
        // News from before that change, and then some that shows when the
        // window has taken it in.
        owner.desk(Action::Rename("Renamed".into())).unwrap();
        owner.feed([Update::Event(Event::ProcessStarted)]);
        until(&copy, |t| t.record().session.event_count() > 0);
        assert_eq!(copy.read(effort).as_deref(), Some("high"));
    });
    same(&copy, &owner);
    assert_eq!(copy.read(|t| t.record().title.clone()), "Renamed");
}

#[test]
fn a_request_opened_with_no_window_is_there_to_answer() {
    let host = Host::new(Some(&replay(ALLOW, &[])));
    let record = Record::new(host.project());
    let owner = host.engine.adopt(record, Model::default());
    let settings = Settings {
        model: Model::default(),
        effort: None,
        permissions: Permissions::Manual,
    };
    let engine = &host.engine;
    let sent = engine.send_prompt(
        "p",
        owner.id(),
        "Create hello.txt",
        settings.clone(),
        &settings,
    );
    sent.recv_blocking().unwrap().unwrap();
    until(&owner, |t| t.request_id().is_some());

    let window = Window::new(&host);
    window.engine.loaded(&host.project());
    let copy = loop {
        if let Feed::Created(copy) = window.feed.recv_blocking().unwrap() {
            break copy;
        }
    };
    until(&copy, |t| t.request_id().is_some());
    same(&copy, &owner);
    let request = copy.read(Thread::request_id).unwrap();
    let reply = Reply::Allow {
        choices: Vec::new(),
    };
    copy.desk(Action::Answer { request, reply }).unwrap();
    until(&copy, done);
    same(&copy, &owner);
}

#[test]
fn an_engine_that_comes_back_with_less_replaces_the_copy() {
    let mut host = Host::new(None);
    host.release("go");
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let turn = |text: &str, owner: &ThreadHandle| {
        copy.desk(Action::Submit(text.into())).unwrap();
        until(&copy, done);
        same(&copy, owner);
    };
    turn("First", &owner);
    let (unsent, _) = window.thread(&host);
    owner.drain_saves();
    let folder = host.saved_folder(copy.id());
    let files = || {
        let files = fs::read_dir(&folder).unwrap();
        files.map(|file| file.unwrap().path())
    };
    let earlier: Vec<_> = files()
        .map(|path| (fs::read(&path).unwrap(), path))
        .collect();
    turn("Second", &owner);

    // The engine goes, and the window keeps what it had and refuses changes.
    host.engine.shutdown();
    window.gone();
    let kept = copy.read(view);
    let refused = copy.desk(Action::Rename("Too late".into()));
    let why = format!("{:?}", refused.unwrap_err());
    assert!(why.contains("lost its connection"), "{why}");
    assert_eq!(copy.read(|t| t.record().session.turns().len()), 2);
    assert_eq!(copy.read(|t| t.record().title.clone()), "First");
    assert!(copy.read(|t| t.error().is_some()));
    assert_ne!(copy.read(view), kept, "the window says why");
    let typed = unsent.desk(Action::KeepDraft("Typed while lost".into()));
    assert_eq!(typed, Ok(Done::Yes));
    assert_eq!(
        unsent.read(|t| t.record().draft.clone()),
        "Typed while lost"
    );

    // The next engine never saw the second turn, as after a crash.
    files().for_each(|path| fs::remove_file(path).unwrap());
    for (bytes, path) in earlier {
        fs::write(path, bytes).unwrap();
    }
    host.restart();
    window.relink(&host);
    let owner = host.engine.thread(copy.id()).unwrap_or_else(|| {
        panic!("the restarted engine has the thread");
    });
    until(&copy, |t| t.record().session.turns().len() == 1);
    same(&copy, &owner);
    // The new engine has what was typed, for a thread it had never saved.
    unsent.drain_saves();
    let owner = host.engine.thread(unsent.id()).unwrap();
    same(&unsent, &owner);
    assert_eq!(owner.read(|t| t.record().draft.clone()), "Typed while lost");
}

impl Host {
    fn saved_folder(&self, id: &str) -> PathBuf {
        let projects = fs::read_dir(self.dir.path().join("support/threads/v2")).unwrap();
        let mut folders = projects.map(|project| project.unwrap().path().join(id));
        folders.find(|folder| folder.exists()).unwrap()
    }

    /// Quits with one finished turn in a thread, and starts again. Its transcript
    /// is only on disk then.
    fn with_a_saved_thread(&mut self) -> String {
        self.release("go0");
        let record = Record::new(self.project());
        let owner = self.engine.adopt(record, Model::default());
        owner.desk(Action::Submit("First".into())).unwrap();
        until(&owner, done);
        self.engine.shutdown();
        fs::remove_file(self.project().join("go0")).unwrap();
        self.restart();
        owner.id().to_owned()
    }
}

impl Window {
    /// Lists the saved threads, as a window does when it starts.
    fn list(&self, host: &Host) {
        self.engine.load(&host.project(), Model::default()).unwrap();
    }

    fn pair(&self, host: &Host, id: &str) -> (ThreadHandle, ThreadHandle) {
        let copy = self.engine.thread(id).unwrap();
        copy.drain_saves();
        (copy, host.engine.thread(id).unwrap())
    }
}

fn opened(thread: &Thread) -> bool {
    thread.record().opened()
}

#[test]
fn a_transcript_comes_when_the_window_wants_it_or_the_thread_goes_on() {
    let mut host = Host::new(None);
    let id = host.with_a_saved_thread();
    let window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    assert!(!copy.read(opened) && !owner.read(opened));
    assert_eq!(copy.state(), State::Done);
    // The rest of the thread is not held up by it.
    copy.desk(Action::Rename("Renamed".into())).unwrap();
    same(&copy, &owner);
    assert!(!owner.read(opened));

    // Another client reads it, which is nothing to this window yet.
    assert!(owner.opened().recv_blocking().is_err());
    copy.drain_saves();
    assert!(!copy.read(opened));
    copy.take_news();
    copy.desk(Action::OpenTranscript).unwrap();
    until_news(&copy, |notice| matches!(notice, Notice::Opened));
    assert_eq!(copy.read(|t| t.record().session.turns().len()), 1);
    same(&copy, &owner);

    // Another client goes on with a thread that this window only lists.
    host.engine.shutdown();
    host.restart();
    let window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    let settings = Settings {
        model: Model::default(),
        effort: None,
        permissions: Permissions::Manual,
    };
    let sent = host
        .engine
        .send_prompt("p", &id, "Second", settings.clone(), &settings);
    sent.recv_blocking().unwrap().unwrap();
    until(&copy, |t| text(t).contains("Second"));
    assert_eq!(copy.read(|t| t.record().session.turns().len()), 2);
    assert!(copy.busy());
    host.release("go");
    until(&copy, done);
    same(&copy, &owner);
}

/// Follows a copy until it hears this.
fn until_news(copy: &ThreadHandle, wanted: impl Fn(&Notice) -> bool) {
    let wake = copy.wake();
    while !copy.take_news().notices.iter().any(&wanted) {
        wake.recv_blocking().unwrap();
    }
}

#[test]
fn a_prompt_waits_for_the_transcript_and_goes_on_from_it() {
    let mut host = Host::new(None);
    let mut record = Record::new(host.project());
    // Long enough to see it wait.
    let long = "reply ".repeat(2_000_000);
    record.session.import_exchange("Go".into(), long);
    let id = record.id.clone();
    host.history().save(&record).unwrap();
    host.restart();
    let window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    host.release("go");
    copy.desk(Action::Submit("And now?".into())).unwrap();
    assert_eq!(copy.preparing(), Some("Opening…"));
    until(&copy, |t| {
        done(t) && opened(t) && t.record().session.turns().len() == 2
    });
    same(&copy, &owner);
}

#[test]
fn a_transcript_that_cannot_be_read_says_so_in_the_window_and_stays() {
    let mut host = Host::new(None);
    let id = host.with_a_saved_thread();
    let snapshot = host.saved_folder(&id).join("snapshot.json");
    let good = fs::read(&snapshot).unwrap();
    fs::write(&snapshot, "{").unwrap();
    let window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    copy.desk(Action::OpenTranscript).unwrap();
    until_news(&copy, |notice| matches!(notice, Notice::Opened));
    assert!(!copy.read(opened));
    assert!(copy.error().unwrap().contains("read this conversation"));
    copy.desk(Action::Rename("Broken".into())).unwrap();
    same(&copy, &owner);
    assert_eq!(fs::read(&snapshot).unwrap(), b"{");

    // Showing it again tries again.
    fs::write(&snapshot, good).unwrap();
    copy.desk(Action::OpenTranscript).unwrap();
    until(&copy, opened);
    same(&copy, &owner);
}

#[test]
fn a_transcript_wanted_with_no_engine_comes_with_the_next_link() {
    let mut host = Host::new(None);
    let id = host.with_a_saved_thread();
    let mut window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    window.cut();
    copy.desk(Action::OpenTranscript).unwrap();
    assert!(!copy.read(opened) && copy.error().is_none());
    window.relink(&host);
    until(&copy, opened);
    same(&copy, &owner);
}

#[test]
fn a_grant_for_the_session_is_given_and_ended_over_a_link() {
    let host = Host::new(Some(&offering()));
    host.release("release");
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let ask = |text: &str| {
        copy.desk(Action::Submit(text.into())).unwrap();
        until(&copy, |t| t.request_id().is_some());
        copy.request_id().unwrap()
    };
    let grants = |thread: &ThreadHandle| thread.read(|t| t.allowed().to_vec());
    let request = ask("Commit");
    copy.desk(Action::AllowForSessionAtTheComputer { request })
        .unwrap();
    until(&copy, done);
    same(&copy, &owner);
    assert_eq!(grants(&copy).len(), 1);
    assert_eq!(grants(&copy), grants(&owner));
    copy.desk(Action::AskAgain).unwrap();
    assert!(grants(&copy).is_empty() && grants(&owner).is_empty());

    // The mode of a started thread changes from the window too, and what runs
    // keeps its own.
    let request = ask("Again");
    let auto = Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    copy.desk(auto).unwrap();
    assert_eq!(
        copy.read(Thread::still_running_on),
        Some(Permissions::Manual)
    );
    let reply = Reply::Allow {
        choices: Vec::new(),
    };
    copy.desk(Action::Answer { request, reply }).unwrap();
    until(&copy, done);
    same(&copy, &owner);
    assert_eq!(copy.read(Thread::still_running_on), None);
}

/// Edit takes a queued prompt back into the composer. A window that dies before
/// it says what the composer holds must not take the prompt with it.
#[test]
fn a_prompt_taken_back_by_a_window_that_dies_is_in_the_draft() {
    let host = Host::new(None);
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("First".into())).unwrap();
    until(&copy, |t| text(t).contains(HALF));
    copy.desk(Action::Enqueue("Second".into())).unwrap();
    copy.desk(Action::KeepDraft("Unsent.".into())).unwrap();
    let taken = copy.desk(Action::TakeQueued { first: 0 });
    assert_eq!(taken, Ok(Done::Text("Second".into())));
    window.cut();
    owner.drain_saves();
    let saved = host.saved();
    let kept = saved.iter().find(|record| record.id == copy.id()).unwrap();
    assert_eq!(kept.draft, "Unsent. Second");
}

#[test]
fn damaged_lines_the_wrong_build_and_a_second_window_end_only_that_link() {
    let host = Host::new(None);
    let hello = serde_json::json!({"Hello": {"build": BUILD}}).to_string();
    let too_long = "x".repeat(5000);
    for lines in [
        "not JSON".to_owned(),
        r#"{"Nothing":1}"#.to_owned(),
        too_long.clone(),
        format!("{hello}\n{{"),
        format!("{hello}\n{hello}"),
        format!("{hello}\n{{\"Loaded\":\"{}\"}}", "x".repeat(70_000)),
    ] {
        let (mut socket, serving) = host.serve();
        // The engine may hang up before all of it is written.
        let _ = writeln!(socket, "{lines}");
        let _ = socket.shutdown(Shutdown::Write);
        let ended = serving.join().unwrap();
        assert!(matches!(ended, Err(LinkError::Broken(_))), "{ended:?}");
    }

    // A stranger can't have a long line read by naming a kind that may be long.
    let (mut socket, serving) = host.serve();
    let _ = write!(socket, "{{\"Hold\":\"{too_long}");
    let ended = serving.join().unwrap();
    let why = LinkError::Broken("a line was too long".into());
    assert_eq!(ended, Err(why));

    let window = Window::new(&host);
    let other = Engine::linked(None);
    let (socket, serving) = host.serve();
    assert!(matches!(
        other.connect(socket, BUILD),
        Err(LinkError::Taken)
    ));
    assert!(serving.join().unwrap().is_err());

    let (near, far) = UnixStream::pair().unwrap();
    let engine = host.engine.clone();
    let serving = thread::spawn(move || engine.serve(far, "another build"));
    let refused = other.connect(near, BUILD);
    assert!(
        matches!(&refused, Err(LinkError::Build { engine }) if engine == "another build"),
        "{refused:?}"
    );
    assert!(serving.join().unwrap().is_err());

    // The first window works on.
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Rename("Still linked".into())).unwrap();
    same(&copy, &owner);
}

#[test]
fn a_long_word_of_the_host_reaches_the_window() {
    let host = Host::new(None);
    let window = Window::new(&host);
    // As a list of many paired phones is.
    let long = serde_json::Value::from("x".repeat(500_000));
    host.engine.tell_window_of_host(long.clone());
    loop {
        match window.feed.recv_blocking().unwrap() {
            Feed::Host(value) if value == long => break,
            Feed::Lost => panic!("the link ended"),
            _ => {}
        }
    }
}

#[test]
fn a_prompt_that_waited_is_there_after_a_restart_and_goes_once() {
    let mut host = Host::new(None);
    let owner = host
        .engine
        .adopt(Record::new(host.project()), Model::default());
    owner.desk(Action::Submit("First".into())).unwrap();
    until(&owner, |t| text(t).contains(HALF));
    let id = owner.id().to_owned();
    let settings = Settings {
        model: Model::default(),
        effort: None,
        permissions: Permissions::Manual,
    };
    let send = |engine: &Engine| {
        engine
            .send_prompt("next", &id, "Second", settings.clone(), &settings)
            .recv_blocking()
            .unwrap()
    };
    assert_eq!(send(&host.engine), Ok(Accepted::Queued));
    host.engine.shutdown();

    host.restart();
    let owner = host.engine.thread(&id).unwrap();
    let waiting = |t: &Thread| {
        let prompts: Vec<_> = t
            .queue()
            .prompts()
            .map(|(_, text)| text.to_owned())
            .collect();
        (prompts, t.queue().paused())
    };
    assert_eq!(owner.read(waiting), (vec!["Second".to_owned()], true));
    // A phone that asks again gets the first answer.
    assert_eq!(send(&host.engine), Ok(Accepted::Queued));
    assert_eq!(owner.read(waiting).0.len(), 1);

    host.release("go");
    owner.desk(Action::ResumeQueue { first: 0 }).unwrap();
    until(&owner, |t| done(t) && t.record().session.turns().len() == 2);
    owner.drain_saves();
    host.engine.shutdown();
    host.restart();
    let owner = host.engine.thread(&id).unwrap();
    assert_eq!(owner.read(waiting), (vec![], false));
}

/// What differs between two runs of the same steps: ids, times and folders.
fn alike(thread: &Thread) -> String {
    let record = thread.record();
    let session = &record.session;
    format!(
        "{:#?}",
        (
            (
                &record.title,
                record.pinned,
                record.archived,
                record.settled
            ),
            (
                thread.summary().unread,
                &record.draft,
                &record.model,
                &record.effort
            ),
            // Globe's own branch names are random.
            record
                .worktree()
                .map(|w| match w.branch.starts_with("globe/") {
                    true => "one of Globe's",
                    false => w.branch.as_str(),
                }),
            record.permissions,
            (session.turns(), session.requests().len(), session.status()),
            thread
                .queue()
                .prompts()
                .map(|(_, text)| text)
                .collect::<Vec<_>>(),
            (thread.queue().taken(), thread.queue().paused()),
            (thread.error(), thread.stopping(), thread.state().label()),
        )
    )
}

fn git(path: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .arg("-C")
        .arg(path)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// Every desktop action, on a thread in this process and on a copy of one.
/// Each step must answer and end the same, and the copy must agree with its
/// thread after each.
#[test]
fn every_action_does_the_same_to_a_copy() {
    let run = |linked: bool| {
        let host = Host::new(None);
        git(&host.project(), &["init", "-b", "main"]);
        git(&host.project(), &["commit", "--allow-empty", "-m", "start"]);
        let window = linked.then(|| Window::new(&host));
        let make = || match &window {
            Some(window) => window.thread(&host),
            None => {
                let record = Record::new(host.project());
                let thread = host.engine.adopt(record, Model::default());
                (thread.clone(), thread)
            }
        };
        let mut told = Vec::new();
        let settle = |copy: &ThreadHandle, owner: &ThreadHandle| {
            if linked {
                same(copy, owner);
            }
        };
        let (copy, owner) = make();
        let mut step = |action: Action, wait: &dyn Fn(&Thread) -> bool| {
            let acted = copy.desk(action.clone());
            until(&copy, wait);
            settle(&copy, &owner);
            told.push(format!("{action:?} {acted:?}\n{}", copy.read(alike)));
        };
        let now: &dyn Fn(&Thread) -> bool = &|_| true;
        let half = |turn: usize| {
            move |t: &Thread| {
                let turns = t.record().session.turns();
                turns.len() > turn && format!("{:?}", turns[turn]).contains(HALF)
            }
        };
        let model = Model::default();
        step(Action::LookForRepository, now);
        step(Action::Remember, now);
        step(Action::SetDefault(model.clone()), now);
        step(Action::SetModel(model), now);
        step(Action::SetEffort("high".into()), now);
        step(
            Action::ChangePermissionsAtTheComputer(Permissions::Auto),
            now,
        );
        step(Action::AskAgain, now);
        step(Action::OpenTranscript, now);
        step(Action::KeepDraft("A draft".into()), now);
        step(Action::Rename("A name".into()), now);
        step(Action::TogglePin, now);
        step(Action::Report("Something".into()), now);
        step(Action::ClearError, now);
        step(Action::FailFolder("No folder".into()), now);
        step(Action::ClearError, now);
        step(Action::Hold(true), now);
        step(Action::Submit("Held".into()), now);
        step(Action::Hold(false), now);
        step(Action::Stop, now);
        step(Action::Submit("First".into()), &half(0));
        step(Action::Enqueue("Second".into()), now);
        step(Action::Enqueue("Third".into()), now);
        step(Action::Enqueue("Fourth".into()), now);
        step(Action::RemoveQueued { first: 0 }, now);
        step(Action::RemoveQueued { first: 0 }, now);
        step(Action::Stop, &|t| t.stopping());
        step(Action::Save, now);
        step(Action::SaveIfDirty, now);
        host.release("go0");
        until(&copy, |t| !t.busy());
        settle(&copy, &owner);
        step(Action::MarkRead, now);
        let first = owner.read(|t| t.queue().taken());
        step(Action::TakeQueued { first }, now);
        let first = owner.read(|t| t.queue().taken());
        step(Action::ResumeQueue { first }, now);
        host.release("go");
        until(&copy, |t| !t.busy() && t.queue().is_empty());
        settle(&copy, &owner);
        step(Action::MarkRead, now);
        step(Action::ToggleSettled, now);
        step(Action::ToggleSettled, now);
        let now_ms = u64::MAX;
        step(
            Action::SettleIfIdle {
                now_ms,
                in_use: true,
            },
            now,
        );
        step(
            Action::SettleIfIdle {
                now_ms,
                in_use: false,
            },
            now,
        );
        step(Action::ToggleArchive, now);
        step(Action::Rename("Archived".into()), now);
        step(Action::ToggleArchive, now);
        step(Action::StartFresh(0), now);
        step(Action::OpenFolder, &|t| !t.busy());

        let (copy, owner) = make();
        let branch = Action::CreateWorktree {
            branch: "feature".into(),
            base: Some("main".into()),
        };
        let acted = copy.desk(branch);
        until(&copy, |t| !t.busy());
        settle(&copy, &owner);
        told.push(format!("{acted:?}\n{}", copy.read(alike)));

        host.engine.shutdown();
        told
    };
    let (local, linked) = (run(false), run(true));
    assert_eq!(local.len(), linked.len());
    for (local, linked) in local.iter().zip(&linked) {
        assert_eq!(local, linked);
    }
}

/// Run with `--ignored --nocapture` to see what a waiting action costs.
#[test]
#[ignore = "a measurement, not a check"]
fn round_trip() {
    let host = Host::new(None);
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let time = |thread: &ThreadHandle| {
        let mut taken: Vec<_> = (0..2000)
            .map(|_| {
                let start = Instant::now();
                thread.desk(Action::SetDefault(Model::default())).unwrap();
                start.elapsed()
            })
            .collect();
        taken.sort();
        (taken[1000], taken[1980])
    };
    println!("median and 99th, here: {:?}", time(&owner));
    println!("median and 99th, linked: {:?}", time(&copy));
}
