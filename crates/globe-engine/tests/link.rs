//! A window linked to an engine that owns the threads, over real sockets, with
//! fake CLIs.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use async_channel::Receiver;
use common::{HALF, limited, offering, replay, talker};
use globe_core::{
    git::{self, Area, Workspace},
    runtime::{Permissions, Update},
    session::{self, Event, Outcome, Picture, Retry, Status as SessionStatus, Task, TaskId},
    usage::{Limit, Limits, Spent, Tokens},
};
use globe_engine::{
    accounts::Provider,
    archive::Worker,
    engine::{
        Accepted, Engine, Feed, Left, LinkError, ListChange, Notice, Settings, Space, Status,
        ThreadHandle, cli,
    },
    history::{History, Record, Visibility, millis},
    models::{Catalog, Model},
    thread::{Action, Done, Message, Refusal, Reply, State, Thread, WorkspaceChoice},
};
use std::{
    fs,
    io::Write,
    net::Shutdown,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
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
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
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
            instructions: None,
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

#[test]
fn a_handoff_draft_reaches_the_linked_window_without_starting_a_turn() {
    use globe_core::portable::{Exchange, ThreadCopy};
    let host = Host::new(None);
    let mut window = Window::new(&host);
    let space = Host::space(host.dir.path());
    let copy = ThreadCopy::select(
        "remote",
        1,
        [Exchange {
            user: "Review this".into(),
            assistant: "Reviewed".into(),
        }]
        .into_iter(),
    )
    .unwrap();
    let draft = "Check the proposed changes.";
    let (id, created) = host
        .engine
        .import_handoff(
            &space,
            copy,
            r#"["peer","remote","move-2"]"#,
            "Review",
            Some(draft),
        )
        .unwrap();
    assert!(created);
    window.engine.sync();
    let thread = window.engine.thread(&id).unwrap();
    assert_eq!(thread.record().draft, draft);
    assert!(thread.read(|t| t.agent().is_none() && t.queue().is_empty()));
    window.cut();
    window.engine.shutdown();
    host.engine.shutdown();
}

#[test]
fn an_incoming_copy_is_saved_once_by_the_linked_archive_owner() {
    use globe_core::portable::{Exchange, ThreadCopy};
    let host = Host::new(None);
    let mut window = Window::new(&host);
    let space = Host::space(host.dir.path());
    let copy = ThreadCopy::select(
        "remote",
        1,
        [Exchange {
            user: "Review on this Mac".into(),
            assistant: "This answer crosses the IPC frame limit. ".repeat(200),
        }]
        .into_iter(),
    )
    .unwrap();
    let save = |window: &Window| {
        window
            .engine
            .import_copy(&space, copy.clone())
            .recv_blocking()
            .unwrap()
    };
    let Accepted::ThreadStarted(id) = save(&window).unwrap() else {
        panic!("missing copy")
    };
    assert!(window.engine.accepts_copy(&space));
    assert_eq!(
        window.engine.import_handoff(
            &space,
            copy.clone(),
            r#"["peer","remote","move-1"]"#,
            "Review",
            Some("Continue here"),
        ),
        Err(globe_engine::engine::Rejection::SettingsChanged)
    );
    assert!(host.engine.thread(&id).is_some());
    assert!(window.engine.thread(&id).is_some());
    assert_eq!(save(&window), Ok(Accepted::ThreadStarted(id.clone())));
    window.cut();
    assert!(!window.engine.accepts_copy(&space));
    assert!(save(&window).is_err());
    assert_eq!(host.saved().len(), 1);
    window.relink(&host);
    assert_eq!(save(&window), Ok(Accepted::ThreadStarted(id)));
    assert_eq!(host.saved().len(), 1);
    window.cut();
    window.engine.shutdown();
    host.engine.shutdown();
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

/// Git can finish after the last turn. The summary shows zero even before
/// the first count, so check whether the record has received one.
fn outside_count(thread: &Thread) -> Option<u64> {
    serde_json::to_value(thread.record()).unwrap()["outside"].as_u64()
}

/// Everything a window can see of a thread.
fn view(thread: &Thread) -> String {
    format!(
        "{:#?}",
        (
            serde_json::to_value(thread.record()).unwrap(),
            serde_json::to_value(&thread.record().session).unwrap(),
            (
                thread.record().session.requests(),
                thread.record().session.background(),
                thread.record().session.retry(),
                thread.record().session.status(),
            ),
            (
                thread.queue().prompts().collect::<Vec<_>>(),
                thread.queue().previews().collect::<Vec<_>>(),
                thread.queue().paused(),
                thread.queue().sending(),
            ),
            (thread.error(), thread.session_lost(), thread.save_error()),
            (thread.pending(), thread.stopping(), thread.agent()),
            (thread.preparing(), thread.state().label(), thread.busy()),
            (
                thread.can_queue(),
                thread.folder_gone(),
                thread.awaits_commit(),
                thread.instructions()
            ),
            thread.summary(),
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
        copy.desk(Action::Submit(format!("Prompt {i}").into()))
            .unwrap();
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

/// The prompts that started a turn, in order.
fn prompts(thread: &Thread) -> Vec<String> {
    let turns = thread.record().session.turns();
    turns
        .iter()
        .filter_map(|turn| turn.prompt.clone())
        .collect()
}

/// The engine can be busy elsewhere for longer than the window waits. The user is
/// told, and sends again.
#[test]
fn what_the_window_gave_up_on_does_not_happen_later() {
    let host = Host::new(None);
    host.release("go");
    let mut window = Window::new(&host);
    let (other, owner_of_other) = window.thread(&host);
    let (copy, owner) = window.thread(&host);
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (held, holds) = std::sync::mpsc::channel();
    let slow = thread::spawn(move || {
        owner_of_other.read(|_| {
            held.send(()).unwrap();
            let _ = released.recv();
        });
    });
    holds.recv().unwrap();
    // The engine reads this first and waits for the thread, so the prompt is in
    // its hands when the window stops waiting.
    let _ = other.desk(Action::Remember);
    let refused = copy.desk(Action::Submit("Once".into()));
    assert!(matches!(refused, Err(Refusal::Failed(why)) if why.contains("before it heard back")));
    release.send(()).unwrap();
    slow.join().unwrap();
    window.gone();
    assert_eq!(owner.read(prompts), Vec::<String>::new());

    window.relink(&host);
    copy.desk(Action::Submit("Once".into())).unwrap();
    until(&copy, done);
    assert_eq!(owner.read(prompts), ["Once"]);
}

/// The prompt goes out while the window has no link. Its draft still has the
/// words, and would bring them back.
#[test]
fn a_window_that_links_again_hears_that_its_prompt_went_out() {
    let host = Host::new(None);
    host.release("go");
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let typed = |text: &str| Action::KeepDraft(text.into());
    copy.desk(typed("Once")).unwrap();
    copy.drain_saves();
    window.cut();
    owner.desk(Action::Submit("Once".into())).unwrap();
    // Nobody hears the engine's news without a window, so nothing here may.
    while !owner.read(done) {
        thread::sleep(Duration::from_millis(2));
    }
    // Typed behind it, with nobody to save it.
    copy.desk(typed("Once\n\nand more")).unwrap();
    copy.take_news();

    window.relink(&host);
    copy.drain_saves();
    assert_eq!(owner.read(|t| t.record().draft.clone()), "and more");
    let sent = |notice: &Notice| matches!(notice, Notice::Sent(prompt) if *prompt == "Once".into());
    assert_eq!(
        copy.take_news().notices.iter().filter(|n| sent(n)).count(),
        1
    );

    // It has heard now.
    window.cut();
    window.relink(&host);
    copy.drain_saves();
    assert!(!copy.take_news().notices.iter().any(sent));
}

#[test]
fn a_copy_that_does_not_know_the_answer_about_instructions_leaves_it() {
    let host = Host::new(None);
    let window = Window::new(&host);
    for answer in [Some(true), Some(false)] {
        let record = Record::new(host.project());
        let owner = host.engine.adopt(record.clone(), Model::default());
        owner.desk(Action::SetInstructions(answer)).unwrap();
        // As when the window hears of a thread that a phone started.
        let copy = window.engine.adopt(record, Model::default());
        copy.drain_saves();
        assert_eq!(owner.read(Thread::instructions), answer);
    }
}

/// Undo brings a space back at once. The window reads the disk by itself, here
/// before the engine had saved the thread, so its list lacks it.
#[test]
fn a_thread_of_a_space_that_is_back_is_offered_if_the_window_missed_it() {
    let host = Host::new(None);
    host.release("go");
    let window = Window::new(&host);
    let (copy, _) = window.thread(&host);
    copy.desk(Action::Submit("Keep me".into())).unwrap();
    until(&copy, done);
    copy.close();
    while window.feed.try_recv().is_ok() {}
    window.engine.loaded(&host.project());
    let back = loop {
        if let Feed::Created(back) = window.feed.recv_blocking().unwrap() {
            break back;
        }
    };
    assert_eq!(back.id(), copy.id());
    assert_eq!(back.read(|t| t.record().heading().into_owned()), "Keep me");
}

#[test]
fn a_thread_that_was_shut_down_starts_no_agent_whatever_is_asked() {
    let host = Host::new(None);
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    owner.shutdown();
    let _ = owner.desk(Action::Hold(false));
    assert!(owner.desk(Action::Submit("Too late".into())).is_err());
    let _ = copy.desk(Action::Hold(false));
    assert!(copy.desk(Action::Submit("Too late".into())).is_err());
    assert_eq!(owner.read(Thread::agent), None);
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
fn closing_a_thread_during_a_snapshot_leaves_the_window_responsive() {
    let host = Host::new(None);
    repository(&host.project());
    let window = Window::new(&host);
    let (other, _) = window.thread(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("Prompt".into())).unwrap();
    until(&copy, |t| text(t).contains(HALF));

    // Git cannot finish saving the reply until the next window command returns.
    let tree = owner.read(Thread::working_directory);
    let gate = tree.with_file_name("gate");
    assert!(
        Command::new("/usr/bin/mkfifo")
            .arg(&gate)
            .status()
            .unwrap()
            .success()
    );
    let mut release = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(gate)
        .unwrap();
    git(
        &tree,
        &["config", "filter.held.clean", "read line < ../gate; cat"],
    );
    fs::write(tree.join(".gitattributes"), "notes filter=held\n").unwrap();
    fs::write(tree.join("notes"), "work").unwrap();
    host.release("go");
    until(&copy, |t| t.state() == State::Saving);

    copy.close();
    let renamed = other.desk(Action::Rename("Still linked".into()));
    assert_eq!(renamed, Ok(Done::Yes));
    assert!(host.engine.thread(copy.id()).is_none());
    assert_eq!(owner.state(), State::Done);

    // Undo reopens the conversation without attaching a partial snapshot.
    window.engine.loaded(&host.project());
    window.engine.sync();
    let back = window.engine.thread(copy.id()).unwrap();
    assert_eq!(back.state(), State::Done);
    writeln!(release, "go").unwrap();
    assert_eq!(fs::read_to_string(tree.join("notes")).unwrap(), "work");
    git(&tree, &["config", "filter.held.clean", "cat"]);
    back.desk(Action::Submit("Continue".into())).unwrap();
    until(&back, |t| t.record().turn_count() == 2 && done(t));
    assert!(back.read(|t| t.can_fork_after(0)).is_err());
    assert_eq!(back.read(|t| t.can_fork_after(1)), Ok(()));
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
    // No thread file has the answer, because it is the space's.
    copy.desk(Action::SetInstructions(Some(true))).unwrap();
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
    assert!(window.engine.holds_unsaved());
    // A window sets these as it opens, before it has a link.
    let default = Model {
        id: Some("sonnet".into()),
        ..Model::default()
    };
    for action in [
        Action::SetInstructions(Some(true)),
        Action::SetDefault(default.clone()),
    ] {
        assert_eq!(unsent.desk(action), Ok(Done::Yes));
    }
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
    assert_eq!(owner.read(Thread::instructions), Some(true));
    // The new engine has what was typed, for a thread it had never saved.
    unsent.drain_saves();
    let owner = host.engine.thread(unsent.id()).unwrap();
    same(&unsent, &owner);
    assert_eq!(owner.read(|t| t.record().draft.clone()), "Typed while lost");
    assert_eq!(owner.read(Thread::instructions), Some(true));
    assert_eq!(owner.read(|t| t.model(&Catalog::loading())), default);
    assert!(!window.engine.holds_unsaved());
    // It has a file by now, without another change.
    owner.drain_saves();
    let saved = host.saved();
    let draft = saved.iter().find(|record| record.id == unsent.id());
    assert_eq!(draft.unwrap().draft, "Typed while lost");
}

/// As after a host that died before the first save of a thread.
#[test]
fn a_thread_that_only_the_window_has_is_saved_as_the_engine_takes_it_up() {
    let host = Host::new(None);
    let window = Window::new(&host);
    let mut record = Record::new(host.project());
    record
        .session
        .apply(Event::Sent(session::Command::Prompt("Go".into())));
    let outcome = Outcome::Completed;
    record.session.apply(Event::TurnFinished { outcome });
    let id = record.id.clone();
    window.engine.adopt(record, Model::default()).drain_saves();
    host.engine.thread(&id).unwrap().drain_saves();
    let saved = host.saved();
    let turns = saved.iter().find(|record| record.id == id).unwrap();
    assert_eq!(turns.session.turns().len(), 1);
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
fn snooze_and_archive_survive_a_restart_without_opening_or_losing_the_conversation() {
    let mut host = Host::new(None);
    let id = host.with_a_saved_thread();
    let window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    copy.desk(Action::KeepDraft("Continue here".into()))
        .unwrap();
    copy.desk(Action::TogglePin).unwrap();
    copy.desk(Action::Snooze { until_ms: None }).unwrap();
    same(&copy, &owner);
    assert!(!owner.read(opened));
    host.engine.shutdown();
    host.restart();

    let window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    assert_eq!(
        copy.record().visibility,
        Visibility::Snoozed { until_ms: None }
    );
    assert_eq!(copy.desk(Action::Wake), Ok(Done::Yes));
    assert_eq!(copy.desk(Action::Wake), Ok(Done::No));
    copy.desk(Action::Archive).unwrap();
    assert_eq!(
        copy.desk(Action::Submit("No".into())),
        Err(Refusal::Archived)
    );
    assert_eq!(
        copy.desk(Action::Enqueue("No".into())),
        Err(Refusal::Archived)
    );
    let settings = Settings {
        model: Model::default(),
        effort: None,
        permissions: Permissions::Manual,
    };
    let sent = host
        .engine
        .send_prompt("late", &id, "No", settings.clone(), &settings);
    // The phone must not learn that a hidden thread even exists.
    assert!(matches!(
        sent.recv_blocking().unwrap(),
        Err(globe_engine::engine::Rejection::NotFound)
    ));
    same(&copy, &owner);
    assert!(!owner.read(opened));
    host.engine.shutdown();
    host.restart();

    let owner = host.engine.thread(&id).unwrap();
    assert_eq!(owner.record().visibility, Visibility::Archived);
    assert_eq!(owner.desk(Action::Unarchive), Ok(Done::Yes));
    assert_eq!(owner.desk(Action::Unarchive), Ok(Done::No));
    assert!(!owner.read(opened));
    owner.drain_saves();
    let saved = host.saved();
    assert_eq!(saved[0].visibility, Visibility::Visible);
    assert!(saved[0].pinned);
    assert_eq!(saved[0].draft, "Continue here");
    assert_eq!(saved[0].session.turns().len(), 1);
    assert_eq!(saved[0].session.turns()[0].prompt.as_deref(), Some("First"));
}

#[test]
fn a_snooze_deadline_wakes_the_window_without_opening_a_transcript_or_sending_a_prompt() {
    let mut host = Host::new(None);
    let id = host.with_a_saved_thread();
    let window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    let until_ms = millis(SystemTime::now()) + 500;
    copy.desk(Action::Snooze {
        until_ms: Some(until_ms),
    })
    .unwrap();
    until(&copy, |t| t.summary().open());
    assert!(millis(SystemTime::now()) >= until_ms);
    same(&copy, &owner);
    assert!(!owner.read(opened) && !copy.read(opened));
    assert!(owner.read(|t| t.agent().is_none()));
    assert_eq!(
        copy.desk(Action::Snooze { until_ms: Some(1) }),
        Err(Refusal::Outdated)
    );
}

#[test]
fn a_new_follow_up_wakes_a_snoozed_agent_and_archive_cannot_hide_its_queue() {
    let host = Host::new(None);
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("First".into())).unwrap();
    until(&copy, |t| text(t).contains(HALF));
    copy.desk(Action::Snooze { until_ms: None }).unwrap();
    assert!(owner.read(|t| t.busy() && t.summary().visibility.snoozed()));
    copy.desk(Action::Enqueue("Second".into())).unwrap();
    assert!(copy.read(|t| t.summary().open()));
    copy.desk(Action::HoldQueued(Some(0))).unwrap();
    host.release("go");
    until(&copy, |t| !t.busy());
    assert_eq!(copy.desk(Action::Archive), Err(Refusal::Busy));
    assert_eq!(owner.read(|t| t.queue().len()), 1);
    copy.desk(Action::HoldQueued(None)).unwrap();
    until(&copy, |t| t.record().session.turns().len() == 2 && done(t));
    same(&copy, &owner);
    assert_eq!(owner.read(prompts), ["First", "Second"]);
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
    record
        .session
        .import_exchange("Go".into(), "First reply".into());
    let id = record.id.clone();
    host.history().save(&record).unwrap();
    host.restart();
    let window = Window::new(&host);
    window.list(&host);
    let (copy, owner) = window.pair(&host, &id);
    assert!(!copy.read(opened) && !owner.read(opened));
    copy.desk(Action::Submit("And now?".into())).unwrap();
    // Opening can finish before the action reply reaches the window.
    until(&copy, |t| text(t).contains(HALF));
    assert!(copy.read(opened));
    assert_eq!(copy.read(prompts), ["Go", "And now?"]);
    assert!(copy.read(|t| text(t).contains("First reply")));
    host.release("go");
    until(&copy, done);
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

/// The window changes some things in its copy before the engine has heard of them.
#[test]
fn a_time_that_the_user_took_back_stays_gone_in_the_window() {
    let host = Host::new(Some(&limited()));
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("What is a git worktree?".into()))
        .unwrap();
    until(&copy, |t| t.state() == State::Failed);
    let at_ms = millis(SystemTime::now() + Duration::from_secs(60));
    copy.desk(Action::GoOnAt { at_ms, again: true }).unwrap();
    until(&copy, |t| t.goes_on_ms().is_some());
    copy.desk(Action::SetEffort("high".into())).unwrap();
    until(&copy, |t| t.goes_on_ms().is_none());
    copy.desk(Action::UseSelection).unwrap();
    until(&copy, |t| t.goes_on_ms().is_some());
    copy.desk(Action::Stay).unwrap();
    for held in [true, false, true, false] {
        copy.desk(Action::Hold(held)).unwrap();
        assert_eq!(copy.read(|t| t.goes_on_ms()), None);
        copy.drain_saves();
    }
    same(&copy, &owner);
    assert_eq!(owner.read(|t| t.goes_on_ms()), None);
}

/// The engine keeps a queued prompt back while the window rewrites it. A window
/// that dies meanwhile leaves the old words, which nobody wants sent any more.
#[test]
fn a_prompt_that_a_dead_window_was_rewriting_waits_for_the_user() {
    let host = Host::new(None);
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("First".into())).unwrap();
    until(&copy, |t| text(t).contains(HALF));
    copy.desk(Action::Enqueue("Second".into())).unwrap();
    copy.desk(Action::HoldQueued(Some(0))).unwrap();
    window.cut();
    host.release("go");
    until(&owner, |t| !t.busy());
    assert_eq!(owner.read(|t| t.record().session.turns().len()), 1);
    assert!(owner.read(|t| t.queue().paused() && t.queue().len() == 1));

    // The next window can send it on.
    window.relink(&host);
    same(&copy, &owner);
    copy.desk(Action::ResumeQueue).unwrap();
    until(&copy, |t| t.record().session.turns().len() == 2 && done(t));
    same(&copy, &owner);
}

/// The window makes a picture ready, and the engine keeps the file, sends it and
/// deletes it.
#[test]
fn a_picture_goes_over_the_link_to_the_engine_that_sends_it() {
    let host = Host::new(None);
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let folder = owner.read(Thread::pictures_folder).unwrap();
    assert_eq!(copy.read(Thread::pictures_folder), Some(folder.clone()));
    let picture = |file: &str| Picture {
        document: None,
        file: file.into(),
        width: 1,
        height: 1,
    };
    let message = |text: &str, file: &str| Message {
        text: text.into(),
        pictures: vec![picture(file)],
    };
    for file in ["a.png", "b.png", "c.png"] {
        copy.save_picture(file, file.into()).unwrap();
        assert_eq!(fs::read(folder.join(file)).unwrap(), file.as_bytes());
    }
    let private = fs::metadata(folder.join("a.png")).unwrap();
    assert_eq!(private.permissions().mode() & 0o777, 0o600);
    // No name leads out of the folder.
    for file in ["../a.png", "/a.png", "", "a/b.png"] {
        assert!(copy.save_picture(file, Vec::new()).is_err(), "{file}");
    }

    copy.desk(Action::Submit(message("First", "a.png")))
        .unwrap();
    until(&copy, |t| text(t).contains(HALF));
    copy.desk(Action::Enqueue(message("Second", "b.png")))
        .unwrap();
    same(&copy, &owner);
    let queued = |t: &Thread| t.queue().message(0).cloned();
    assert_eq!(copy.read(queued), Some(message("Second", "b.png")));
    // One that the user takes out again is gone. One that a prompt shows stays.
    copy.desk(Action::KeepDraft(message("Third", "c.png")))
        .unwrap();
    copy.desk(Action::KeepDraft(message("Third", "a.png")))
        .unwrap();
    copy.desk(Action::Discard(picture("c.png"))).unwrap();
    host.release("go");
    until(&copy, |t| t.record().session.turns().len() == 2 && done(t));
    same(&copy, &owner);
    let shown = |t: &Thread| {
        let turns = t.record().session.turns().iter();
        turns.map(|turn| turn.pictures.clone()).collect::<Vec<_>>()
    };
    let sent = vec![vec![picture("a.png")], vec![picture("b.png")]];
    assert_eq!(copy.read(shown), sent);
    assert!(folder.join("a.png").exists() && folder.join("b.png").exists());
    assert!(!folder.join("c.png").exists());

    // Without a link none is lost: the window says that it wasn't kept, and the
    // draft that names one goes with the next link.
    window.cut();
    assert!(copy.save_picture("d.png", Vec::new()).is_err());
    copy.desk(Action::KeepDraft(message("Later", "a.png")))
        .unwrap();
    window.relink(&host);
    same(&copy, &owner);
    let draft = owner.read(|t| t.record().draft_message());
    assert_eq!(draft, message("Later", "a.png"));
}

#[test]
fn a_linked_document_is_private_and_survives_source_removal_and_queueing() {
    let host = Host::new(None);
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let folder = owner.read(Thread::pictures_folder).unwrap();
    let bytes = b"column,value\nx,1";
    let source = tempfile::tempdir().unwrap();
    let file = source.path().join("report.csv");
    fs::write(&file, bytes).unwrap();
    let doc = Picture::document(
        "1439af67-17cd-43a2-8dc5-5105d369f80e",
        "report.csv".into(),
        bytes.len(),
    )
    .unwrap();
    copy.save_document(&doc, &fs::read(&file).unwrap()).unwrap();
    fs::remove_file(&file).unwrap();
    let path = doc.path(&folder).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(copy.save_document(&doc, bytes).is_err());
    copy.desk(Action::Submit("First".into())).unwrap();
    until(&copy, |t| text(t).contains(HALF));
    let follow = Message {
        text: String::new(),
        pictures: vec![doc.clone()],
    };
    copy.desk(Action::Enqueue(follow.clone())).unwrap();
    same(&copy, &owner);
    assert_eq!(owner.read(|t| t.queue().message(0).cloned()), Some(follow));
    host.release("go");
    until(&copy, |t| t.record().session.turns().len() == 2 && done(t));
    same(&copy, &owner);
    let turn = owner.record().session.turns()[1].clone();
    assert_eq!(turn.prompt.as_deref(), Some(""));
    assert_eq!(turn.pictures[0].document_bytes(&folder).unwrap(), bytes);
    let mut renamed = doc.clone();
    renamed.document.as_mut().unwrap().name = "renamed.csv".into();
    owner.desk(Action::Discard(renamed)).unwrap();
    owner.drain_saves();
    assert!(path.exists(), "the transcript still owns this file");
    fs::remove_file(&path).unwrap();
    fs::write(&file, bytes).unwrap();
    std::os::unix::fs::symlink(&file, &path).unwrap();
    assert!(doc.document_bytes(&folder).is_err());
    fs::remove_file(&path).unwrap();

    let spare = Picture::document(
        "ce0f10fd-535e-40ca-9f9a-fcb69d61100e",
        "spare.txt".into(),
        bytes.len(),
    )
    .unwrap();
    copy.save_document(&spare, bytes).unwrap();
    let original = folder.join("files");
    let moved = source.path().join("unrelated");
    fs::rename(&original, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &original).unwrap();
    assert!(spare.document_bytes(&folder).is_err());
    assert!(copy.save_document(&doc, bytes).is_err());
    assert!(!moved.join(&doc.file).exists());
    owner.desk(Action::Discard(spare.clone())).unwrap();
    owner.drain_saves();
    assert_eq!(fs::read(moved.join(spare.file)).unwrap(), bytes);
}

/// What runs in the background is no part of a transcript, so a window that
/// links again has to hear of it.
#[test]
fn background_work_shows_in_the_next_window_and_stops_from_there() {
    let host = Host::new(None);
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("Build".into())).unwrap();
    host.release("go");
    until(&copy, done);
    let build = Task {
        id: TaskId::new("t"),
        wait: Default::default(),
        workflow: false,
        description: "Build".into(),
        call: None,
    };
    let retry = Retry {
        reason: "It is overloaded.".into(),
        attempt: Some((1, 10)),
    };
    let tasks = vec![build];
    owner.feed([
        Update::Event(Event::Background { tasks }),
        Update::Event(Event::Retrying(retry)),
    ]);
    window.cut();
    window.relink(&host);
    same(&copy, &owner);
    assert_eq!(copy.state(), State::Background);
    assert!(copy.read(|t| t.at_work() && !t.busy()));
    assert_eq!(copy.desk(Action::ToggleSettled), Err(Refusal::Busy));
    let events = copy.read(|t| t.record().session.event_count());
    copy.desk(Action::Stop).unwrap();
    // Stop returns before the runtime records sending the interrupt.
    until(&copy, |t| t.record().session.event_count() > events);
    same(&copy, &owner);
    assert!(copy.stopping());
}

/// The window readies a new worktree with Setup, also one that a phone made
/// while no window was open. The window after it does not do it again.
#[test]
fn a_window_hears_once_of_a_worktree_made_while_none_was_open() {
    let host = Host::new(None);
    repository(&host.project());
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    window.cut();
    host.release("go");
    owner.desk(Action::Submit("Hello".into())).unwrap();
    // Wait on the owner while disconnected. Taking its notices would consume
    // the worktree move before the window can hear it.
    let wake = owner.wake();
    while !owner.read(|t| done(t) && outside_count(t).is_some()) {
        wake.recv_blocking().unwrap();
    }
    assert!(owner.read(|t| t.record().worktree().is_some()));
    window.relink(&host);
    same(&copy, &owner);
    assert_eq!(copy.read(outside_count), Some(0));
    until_news(&copy, |notice| matches!(notice, Notice::Moved));
    window.cut();
    window.relink(&host);
    same(&copy, &owner);
    assert!(!copy.moved_unheard());
}

/// Nobody has to have a window open for a reply to be new.
#[test]
fn a_reply_that_nobody_saw_is_unread_in_the_next_window_and_after_a_restart() {
    let mut host = Host::new(None);
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::Submit("Hello".into())).unwrap();
    until(&copy, |t| text(t).contains(HALF));
    window.cut();
    host.release("go");
    until(&owner, done);
    window.relink(&host);
    same(&copy, &owner);
    let unread = |thread: &ThreadHandle| thread.read(|t| t.summary().unread);
    assert!(unread(&copy));
    window.engine.leave(Left::Bye);
    host.engine.shutdown();

    host.restart();
    let again = Window::new(&host);
    let record = host.saved().remove(0);
    let copy = again.engine.adopt(record, Model::default());
    copy.drain_saves();
    let owner = host.engine.thread(copy.id()).unwrap();
    // The copy came with its transcript, so the engine reads its own.
    assert!(owner.opened().recv_blocking().is_err());
    assert!(unread(&copy) && unread(&owner));
    copy.desk(Action::MarkRead).unwrap();
    same(&copy, &owner);
    owner.drain_saves();
    assert!(!unread(&owner));
    host.engine.shutdown();
    host.restart();
    assert!(!unread(&host.engine.thread(copy.id()).unwrap()));
}

#[test]
fn a_cli_wait_follows_the_reply_through_its_worktree_snapshot() {
    let host = Host::new(None);
    repository(&host.project());
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let changes = window.engine.watch_threads().changes;
    host.release("go");
    let send = |prompt: &str| {
        let (socket, serving) = host.serve();
        let command = cli::Command::Send {
            thread: owner.id().into(),
            prompt: prompt.into(),
            wait: true,
        };
        let cli::Reply::Finished(result) = command.request(socket, BUILD.into()).unwrap() else {
            panic!("expected a completed reply");
        };
        assert!(matches!(result.status, cli::RunStatus::Completed));
        assert_eq!(owner.state(), State::Done);
        assert_eq!(serving.join().unwrap().unwrap(), Left::Command);
    };
    send("First");
    assert_eq!(owner.read(|t| t.can_fork_after(0)), Ok(()));
    until(&copy, done);
    assert_eq!(copy.read(|t| t.can_fork_after(0)), Ok(()));
    let mut states = Vec::new();
    while let Ok(update) = changes.try_recv() {
        if let ListChange::Thread(row) = update {
            states.push(row.summary.state);
        }
    }
    states.dedup();
    assert!(
        states.ends_with(&[State::Saving, State::Done]),
        "{states:?}"
    );
    assert_eq!(
        states.iter().filter(|s| **s == State::Done).count(),
        1,
        "{states:?}"
    );

    // A nested repository prevents a snapshot, but the agent can still answer.
    git(&owner.read(Thread::working_directory), &["init", "nested"]);
    send("Second");
    assert!(owner.read(|t| t.can_fork_after(1)).is_err());
    assert_eq!(owner.read(|t| t.can_fork_after(0)), Ok(()));
}

/// The first prompt can wait for a copy of the project, and what is written
/// meanwhile joins the queue.
#[test]
fn a_prompt_joins_the_queue_while_the_first_is_on_its_way() {
    let host = Host::new(None);
    let window = Window::new(&host);
    repository(&host.project());
    let (copy, owner) = window.thread(&host);
    let held = host.engine.hold_steps();
    copy.desk(Action::Submit("First".into())).unwrap();
    until(&copy, |t| t.preparing().is_some());
    assert_eq!(
        copy.desk(Action::SetWorkspace(WorkspaceChoice::Project)),
        Err(Refusal::Busy)
    );
    same(&copy, &owner);
    assert!(copy.can_queue());
    copy.desk(Action::Submit("Second".into())).unwrap();
    same(&copy, &owner);
    assert_eq!(copy.queue().len(), 1);
    drop(held);
    host.release("go");
    until(&copy, |t| {
        t.record().session.turns().len() == 2 && done(t) && outside_count(t).is_some()
    });
    same(&copy, &owner);
    assert_ne!(copy.read(Thread::working_directory), host.project());
}

#[test]
fn a_queued_workspace_choice_cannot_fall_back_to_local_after_checkout_fails() {
    let host = Host::new(None);
    let project = host.project();
    repository(&project);
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::KeepDraft("First".into())).unwrap();
    git(&project, &["branch", &copy.read(Thread::default_branch)]);
    let held = host.engine.hold_steps();
    copy.desk(Action::Submit("First".into())).unwrap();
    copy.desk(Action::Submit("Waiting".into())).unwrap();
    drop(held);
    until(&copy, |t| !t.busy());
    assert!(copy.error().is_some());
    assert!(copy.queue().paused());
    assert_eq!(copy.queue().len(), 1);
    copy.desk(Action::SetWorkspace(WorkspaceChoice::Project))
        .unwrap();
    assert_eq!(copy.desk(Action::ResumeQueue), Err(Refusal::Busy));
    same(&copy, &owner);
    assert!(owner.record().session.turns().is_empty());
    assert_eq!(owner.queue().len(), 1);
    copy.desk(Action::SetWorkspace(WorkspaceChoice::NewWorktree))
        .unwrap();
    copy.desk(Action::CreateWorktree {
        branch: "different".into(),
        base: Some("main".into()),
    })
    .unwrap();
    until(&copy, |t| !t.busy());
    assert_eq!(
        copy.desk(Action::SetWorkspace(WorkspaceChoice::Project)),
        Err(Refusal::NoWorktree)
    );
    host.release("go");
    copy.desk(Action::ResumeQueue).unwrap();
    until(&copy, done);
    assert!(copy.queue().is_empty());
    assert_eq!(
        copy.read(Thread::working_directory),
        owner.read(Thread::working_directory)
    );
    assert_ne!(copy.read(Thread::working_directory), project);
}

#[test]
fn workspace_choice_survives_a_host_restart_and_each_checkout_stages_its_own_edits() {
    let fixture = include_str!("../../../fixtures/claude-code/text.jsonl");
    let mut host = Host::new(Some(&replay(fixture, &[])));
    let project = host.project();
    repository(&project);
    let mut window = Window::new(&host);
    let (local, owner) = window.thread(&host);
    assert_eq!(
        local.desk(Action::SetWorkspace(WorkspaceChoice::Project)),
        Ok(Done::Yes)
    );
    same(&local, &owner);
    let id = local.id().to_owned();
    window.cut();
    host.engine.shutdown();
    host.restart();

    let window = Window::new(&host);
    window.list(&host);
    let (local, owner) = window.pair(&host, &id);
    assert_eq!(
        local.read(Thread::workspace_choice),
        WorkspaceChoice::Project
    );
    assert!(
        !owner.record().vacant(),
        "the choice keeps an empty draft in the sidebar"
    );
    local.desk(Action::Submit("In place".into())).unwrap();
    until(&local, |t| !t.busy() && t.agent().is_none());
    assert!(local.read(done), "{:?}", local.error());
    same(&local, &owner);
    assert_eq!(
        local.desk(Action::SetWorkspace(WorkspaceChoice::NewWorktree)),
        Err(Refusal::Sent)
    );
    let here = local.read(Thread::workspace).unwrap();
    assert_eq!(here, Workspace::Project(project.clone()));
    let received = |folder: &Path| fs::read_to_string(folder.join("received")).unwrap();
    assert!(received(&project).contains("In place"));

    let (isolated, owner) = window.thread(&host);
    isolated.desk(Action::Submit("Isolated".into())).unwrap();
    // Git counts the new `received` file independently of the provider exit.
    until(&isolated, |t| {
        done(t) && t.agent().is_none() && t.outside() > 0
    });
    same(&isolated, &owner);
    let there = isolated.read(Thread::workspace).unwrap();
    assert!(matches!(there, Workspace::Worktree(_)));
    assert!(received(&there.path()).contains("Isolated"));
    assert!(!received(&there.path()).contains("In place"));
    assert!(!received(&project).contains("Isolated"));

    let edit = |place: &Workspace| {
        git::changes(place)
            .unwrap()
            .files
            .into_iter()
            .find(|change| change.path == Path::new("received"))
            .unwrap()
    };
    git::stage(&there, &[edit(&there)]).unwrap();
    assert_eq!(edit(&there).area, Area::Staged);
    assert_eq!(edit(&here).area, Area::Working);
    git::stage(&here, &[edit(&here)]).unwrap();
    git::unstage(&there, &[edit(&there)]).unwrap();
    assert_eq!(edit(&here).area, Area::Staged);
    assert_eq!(edit(&there).area, Area::Working);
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
fn a_turn_is_counted_once_and_the_window_hears_of_the_plan() {
    let host = Host::new(None);
    let window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    let tokens = Tokens {
        input: 5,
        output: 7,
        ..Tokens::default()
    };
    let limits = Limits(vec![Limit {
        key: "five_hour".into(),
        name: "5-hour limit".into(),
        used: 82,
        resets: Some(1),
        model: None,
    }]);
    owner.feed([
        Update::Spent(Spent {
            model: "opus".into(),
            tokens,
        }),
        Update::Limits(limits.clone()),
    ]);
    loop {
        match window.feed.recv_blocking().unwrap() {
            Feed::Limits(provider, heard) => {
                assert_eq!((provider, heard), (Provider::Claude, limits));
                break;
            }
            Feed::Lost => panic!("the link ended"),
            _ => {}
        }
    }
    // Neither is a change to the thread.
    same(&copy, &owner);
    owner.drain_saves();
    // The window reads what the engine wrote, also once the thread is gone.
    copy.close();
    let ledger = window.engine.archive().unwrap().usage();
    let ledger = ledger.recv_blocking().unwrap().unwrap();
    let [entry] = &ledger.entries[..] else {
        panic!("{ledger:?}");
    };
    assert_eq!((&*entry.model, entry.tokens), ("opus", tokens));
    assert_eq!(
        (&entry.project, &*entry.thread),
        (&host.project(), owner.id())
    );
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
            .map(|(_, message)| message.text.clone())
            .collect();
        (prompts, t.queue().paused())
    };
    assert_eq!(owner.read(waiting), (vec!["Second".to_owned()], true));
    // A phone that asks again gets the first answer.
    assert_eq!(send(&host.engine), Ok(Accepted::Queued));
    assert_eq!(owner.read(waiting).0.len(), 1);

    host.release("go");
    owner.desk(Action::ResumeQueue).unwrap();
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
                record.settled,
                record.visibility,
                thread.workspace_choice()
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
            (record.permissions, thread.instructions()),
            (session.turns(), session.requests().len(), session.status()),
            thread
                .queue()
                .prompts()
                .map(|(_, text)| text)
                .collect::<Vec<_>>(),
            (thread.queue().len(), thread.queue().paused()),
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

/// Makes the folder a repository with a commit.
fn repository(path: &Path) {
    git(path, &["init", "-b", "main"]);
    git(path, &["commit", "--allow-empty", "-m", "start"]);
}

/// Every desktop action, on a thread in this process and on a copy of one.
/// Each step must answer and end the same, and the copy must agree with its
/// thread after each.
#[test]
fn every_action_does_the_same_to_a_copy() {
    let run = |linked: bool| {
        let host = Host::new(None);
        repository(&host.project());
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
        step(Action::SetWorkspace(WorkspaceChoice::Project), now);
        step(Action::OpenFolder, &|t| !t.busy());
        step(Action::SetWorkspace(WorkspaceChoice::NewWorktree), now);
        step(Action::NoteOutside(3), now);
        step(Action::NoteOutside(0), now);
        step(Action::Remember, now);
        step(Action::SetDefault(model.clone()), now);
        step(Action::SetInstructions(Some(true)), now);
        step(Action::SetInstructions(Some(true)), now);
        step(Action::SetModel(model), now);
        step(Action::SetEffort("high".into()), now);
        step(
            Action::ChangePermissionsAtTheComputer(Permissions::Auto),
            now,
        );
        step(Action::AskAgain, now);
        step(Action::OpenTranscript, now);
        step(Action::KeepDraft("A draft".into()), now);
        step(Action::Snooze { until_ms: None }, now);
        step(Action::Wake, now);
        step(Action::Archive, now);
        step(Action::Unarchive, now);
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
        step(Action::RemoveQueued(0), now);
        step(Action::RemoveQueued(0), now);
        step(Action::HoldQueued(Some(2)), now);
        let text = "Fifth".into();
        step(Action::RewriteQueued { number: 2, text }, now);
        step(Action::HoldQueued(None), now);
        step(Action::Stop, &|t| {
            t.record().session.status() == SessionStatus::Interrupting
        });
        step(Action::Save, now);
        step(Action::SaveIfDirty, now);
        host.release("go0");
        until(&copy, |t| !t.busy());
        settle(&copy, &owner);
        step(Action::MarkRead, now);
        // Far enough that nothing goes on here.
        let at_ms = u64::MAX;
        for again in [false, true] {
            step(Action::GoOnAt { at_ms, again }, now);
            step(Action::Stay, now);
        }
        host.release("go");
        step(Action::ResumeQueue, &|t| !t.busy() && t.queue().is_empty());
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
        step(Action::Rename("Settled".into()), now);
        step(Action::ToggleSettled, now);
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

        let (copy, owner) = make();
        copy.engine().set_models(Catalog::sample());
        let pin = git::comparison_pin(&host.project()).unwrap();
        let steps = host.engine.hold_steps();
        let acted = copy.desk(Action::SubmitComparison {
            message: "Compare".into(),
            model: Model {
                id: Some("opus".into()),
                ..Model::default()
            },
            effort: Some("high".into()),
            pin: pin.clone(),
        });
        assert_eq!(acted, Ok(Done::Yes));
        for thread in [&copy, &owner] {
            assert!(thread.read(|t| t.comparison_pin() == Some(&pin)));
            assert_eq!(thread.record().draft, "Compare");
        }
        steps.close();
        until(&copy, |t| {
            !t.busy() && t.saving_reply().is_none() && outside_count(t).is_some()
        });
        assert!(copy.read(done));
        assert_eq!(copy.read(outside_count), Some(0));
        assert!(copy.read(|t| t.comparison_pin().is_none()));
        assert_eq!(copy.record().worktree().unwrap().start, pin.commit);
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

#[test]
fn a_private_companion_needs_tracking_and_survives_host_restart() {
    let mut host = Host::new(None);
    let project = host.project();
    let web = project.with_file_name("web");
    fs::create_dir(&web).unwrap();
    repository(&project);
    repository(&web);
    fs::write(web.join("draft"), "owner only").unwrap();
    let mut window = Window::new(&host);
    let (copy, owner) = window.thread(&host);
    copy.desk(Action::CreateWorktree {
        branch: "together".into(),
        base: None,
    })
    .unwrap();
    until(&copy, |t| !t.busy() && t.target().is_some());
    let parent = copy.read(Thread::target).unwrap();
    let plan = git::NestedWorktree::plan_independent(&parent, &web).unwrap();
    let stop = git::Stop::default();
    assert!(
        copy.add_independent_repository(&parent, &plan, &stop)
            .is_err()
    );
    assert!(!plan.target().root.exists());
    let settings = host.dir.path().join("support/spaces.json");
    let tracked =
        serde_json::json!({"projects":[{"root":project,"profile":{"trackedRepositories":[web]}}]});
    fs::write(&settings, tracked.to_string()).unwrap();
    globe_testing::make_private(&settings);
    // The same base commit and branch are still available, but the reviewed source moved.
    git(&web, &["switch", "-c", "moved"]);
    assert!(
        copy.add_independent_repository(&parent, &plan, &stop)
            .is_err()
    );
    assert!(!plan.target().root.exists());
    git(&web, &["switch", "main"]);
    until(&copy, |t| !t.busy());
    copy.add_independent_repository(&parent, &plan, &stop)
        .unwrap();
    until(&copy, |t| {
        !t.busy()
            && t.target()
                .is_some_and(|target| target.tree.companions.len() == 1)
    });
    let pinned = owner.read(Thread::target).unwrap();
    assert_eq!(copy.read(Thread::target), Some(pinned.clone()));
    assert!(!plan.target().root.join("draft").exists());
    assert!(
        copy.add_independent_repository(&parent, &plan, &stop)
            .is_err()
    );
    let id = copy.id().to_owned();
    window.cut();
    drop((copy, owner, window));
    host.restart();
    let target = host
        .engine
        .thread(&id)
        .unwrap()
        .read(Thread::target)
        .unwrap();
    assert_eq!(target, pinned);
    git::NestedWorktree::open(&target, &plan.target().root)
        .unwrap()
        .check()
        .unwrap();
    assert_eq!(fs::read_to_string(web.join("draft")).unwrap(), "owner only");
}
