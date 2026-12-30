//! The desktop and another client drive one engine at once, with fake CLIs.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;
#[path = "engine/mobile.rs"]
mod mobile;

use common::{RESULT, limited, offering, replay};
use globe_core::{
    git::{
        self, Stop,
        github::{Checks, PullRequest, Stage},
    },
    portable::{Exchange, ThreadCopy},
    runtime::{ACCOUNTS, Own, Permissions, Update},
    session::{self, BlockState, Event, Item, ItemContent, Outcome, Picture, RequestId, TurnState},
};
use globe_engine::{
    accounts::Provider,
    archive::Worker,
    branch::{Branch, No},
    engine::{
        Accepted, Answer, Cursor, Engine, Feed, ImageReceipt, ListChange, Pending, Rejection,
        Settings, Space, Start, Status, SupervisedAction, SupervisedId, SupervisedImage,
        SupervisedLaunch, ThreadHandle, ThreadWatch, Verdict,
    },
    history::{Delivered, Delivery, History, Record, Source, WorkspaceChoice, millis},
    models::{Catalog, Model},
    thread::{Action, Alert, Change, Done, Effect, Message, Refusal, Reply, State, Thread},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

const TEXT: &str = include_str!("../../../fixtures/claude-code/text.jsonl");
const ALLOW: &str = include_str!("../../../fixtures/claude-code/permission-allow.jsonl");
const LIMIT: &str = include_str!("../../../fixtures/claude-code/usage-limit.jsonl");
const INTERRUPT: &str = include_str!("../../../fixtures/claude-code/permission-interrupt.jsonl");

/// An engine over temporary folders, as the desktop sets one up.
struct Host {
    engine: Engine,
    dir: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        // Reap this fixture’s provider before its temporary folder goes away.
        self.engine.shutdown();
    }
}

impl Host {
    fn new(script: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("project")).unwrap();
        globe_testing::script(&dir.path().join("replay"), script);
        let engine = Self::engine(dir.path());
        engine.loaded(&Self::project_of(dir.path()));
        Self { engine, dir }
    }

    fn engine(dir: &Path) -> Engine {
        let engine = Engine::new(Some(Worker::start(dir.join("support"))));
        engine.use_program(dir.join("replay"));
        engine.set_spaces(vec![Space {
            root: Self::project_of(dir),
            name: "project".into(),
            symbol: "P".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: None,
        }]);
        engine
    }

    fn project_of(dir: &Path) -> PathBuf {
        dir.join("project").canonicalize().unwrap()
    }

    fn project(&self) -> PathBuf {
        Self::project_of(self.dir.path())
    }

    fn space(&self) -> String {
        self.engine.watch_threads().spaces[0].id()
    }

    fn thread(&self) -> ThreadHandle {
        let record = Record::new(self.project());
        self.engine.adopt(record, Model::default())
    }

    fn saved(&self) -> Vec<Record> {
        let history = History::new(self.dir.path().join("support"));
        history.load(&self.project()).unwrap()
    }

    /// Quits and starts again, with what was saved.
    fn restart(&mut self) {
        self.engine.shutdown();
        self.engine = Self::engine(self.dir.path());
        // Without their transcripts, as the desktop does.
        let archive = self.engine.archive().unwrap();
        let listing = archive.load(self.project(), None).recv_blocking();
        for record in listing.unwrap().unwrap().records {
            self.engine.adopt(record, Model::default());
        }
        self.engine.loaded(&self.project());
    }

    /// Every transcript on disk.
    fn transcripts(&self) -> Vec<PathBuf> {
        let folders = |path: PathBuf| {
            let entries = fs::read_dir(path).unwrap();
            entries.map(|entry| entry.unwrap().path())
        };
        folders(self.dir.path().join("support/threads/v2"))
            .flat_map(folders)
            .map(|thread| thread.join("snapshot.json"))
            .collect()
    }

    /// The lines the CLI was sent.
    fn received(&self) -> usize {
        fs::read_to_string(self.project().join("received")).map_or(0, |lines| lines.lines().count())
    }

    /// Started means that the prompt is in the pipe. A slow CLI reads it later.
    fn wait_for_lines(&self, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.received() < count {
            assert!(Instant::now() < deadline, "the CLI never read the prompt");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn release(&self, file: &str) {
        fs::write(self.project().join(file), "").unwrap();
    }
}

fn settings() -> Settings {
    Settings {
        model: Model::default(),
        effort: None,
        permissions: Permissions::Manual,
    }
}

fn send(host: &Host, change: &str, thread: &ThreadHandle, text: &str) -> Pending {
    let engine = &host.engine;
    engine.send_prompt(change, thread.id(), text, settings(), &settings())
}

fn verdict(pending: Pending) -> Verdict {
    pending.recv_blocking().unwrap()
}

fn uploaded() -> SupervisedImage {
    let image = image::RgbImage::new(2, 2);
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    SupervisedImage {
        receipt: ImageReceipt {
            kind: "image".into(),
            id: uuid::Uuid::new_v4().to_string(),
            name: "screen.png".into(),
            mime_type: "image/png".into(),
            size_bytes: bytes.len(),
        },
        width: image.width(),
        height: image.height(),
        data: bytes.into(),
    }
}

fn image_id(host: &Host, images: &[SupervisedImage], launch: bool) -> SupervisedId {
    SupervisedId {
        launched_by: None,
        project: host.space(),
        command: uuid::Uuid::new_v4().to_string(),
        message: Some(uuid::Uuid::new_v4().to_string()),
        fingerprint: [1; 32],
        launch,
        images: images.iter().map(|i| i.receipt.clone()).collect(),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Turn {
    prompt_id: Option<String>,
    prompt: Option<String>,
    state: TurnState,
    items: Vec<Item>,
}

/// What a client holds of one thread, built only from what its watch says.
struct Client {
    watch: ThreadWatch,
    turns: Vec<Turn>,
    status: Status,
    cursor: Cursor,
}

impl Client {
    fn new(thread: &ThreadHandle) -> Self {
        let watch = thread.watch(None).unwrap();
        let turns = match &watch.start {
            Start::Snapshot(turns) => turns
                .iter()
                .map(|(prompt_id, turn)| Turn {
                    prompt_id: prompt_id.clone(),
                    prompt: turn.prompt.clone(),
                    state: turn.state.clone(),
                    items: turn.items.iter().map(|item| Item::clone(item)).collect(),
                })
                .collect(),
            Start::Changes(_) => panic!("nothing to resume from"),
        };
        Self {
            turns,
            status: watch.status.clone(),
            cursor: watch.cursor.clone(),
            watch,
        }
    }

    fn apply(&mut self, changes: &[Change]) {
        for change in changes {
            match change {
                Change::Turn { turn, header } => {
                    if *turn == self.turns.len() {
                        self.turns.push(Turn {
                            prompt_id: None,
                            prompt: None,
                            state: TurnState::Queued,
                            items: Vec::new(),
                        });
                    }
                    let held = &mut self.turns[*turn];
                    held.prompt_id = header.prompt_id.clone();
                    held.prompt = header.prompt.clone();
                    held.state = header.state.clone();
                }
                Change::Item { turn, item } => {
                    let items = &mut self.turns[*turn].items;
                    match items.iter_mut().find(|held| held.block == item.block) {
                        Some(held) => *held = Item::clone(item),
                        None => items.push(Item::clone(item)),
                    }
                }
                Change::Append { turn, block, text } => {
                    let items = &mut self.turns[*turn].items;
                    let held = items.iter_mut().find(|held| held.block == *block);
                    match &mut held.expect("an item to add to").content {
                        ItemContent::Text(held) | ItemContent::Thinking(held) => {
                            held.push_str(text);
                        }
                        ItemContent::ToolCall(_) => panic!("text added to a tool call"),
                    }
                }
            }
        }
    }

    /// Follows the thread until `done`.
    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        while !done(self) {
            let push = self.watch.pushes.recv_blocking().expect("still watched");
            self.apply(&push.changes);
            self.cursor = push.cursor;
            if let Some(status) = push.status {
                self.status = status;
            }
        }
    }

    fn text(&self) -> String {
        self.turns
            .iter()
            .flat_map(|turn| &turn.items)
            .filter_map(|item| match &item.content {
                ItemContent::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn finished(&self) -> bool {
        !self.turns.is_empty()
            && self
                .turns
                .iter()
                .all(|turn| matches!(turn.state, TurnState::Finished(_)))
    }
}

fn request(client: &mut Client) -> RequestId {
    client.until(|c| c.status.request.is_some());
    client.status.request.as_ref().unwrap().id.clone()
}

#[test]
fn a_clients_prompts_leave_the_desktop_draft_alone() {
    let two = include_str!("../../../fixtures/claude-code/two-turns.jsonl");
    let mut host = Host::new(&replay(two, &[RESULT]));
    let thread = host.thread();
    thread.desk(Action::KeepDraft("Next".into())).unwrap();
    assert_eq!(
        verdict(send(&host, "a", &thread, "Next")),
        Ok(Accepted::Started)
    );
    until(&thread, |t| t.record().session.turn_open());
    assert_eq!(thread.record().draft, "Next");
    assert_eq!(
        verdict(send(&host, "b", &thread, "Next")),
        Ok(Accepted::Queued)
    );
    assert_eq!(thread.record().draft, "Next");
    host.release("release");
    replied(&thread, 2);
    host.restart();
    assert_eq!(host.saved()[0].draft, "Next");
}

#[test]
fn a_supervised_image_only_launch_keeps_its_private_picture_and_receipt() {
    let mut host = Host::new(&replay(TEXT, &[]));
    let image = uploaded();
    let id = image_id(&host, std::slice::from_ref(&image), true);
    assert!(host.engine.supervised_outcome(&id).is_none());
    let held = host.engine.hold_steps();
    let pending = host.engine.launch_supervised(
        &id,
        SupervisedLaunch {
            text: "",
            title: "Screen",
            group: None,
            model: Model::default(),
            interaction: Default::default(),
            workspace: WorkspaceChoice::Project,
        },
        vec![image.clone()],
    );
    let again = host.engine.supervised_outcome(&id).unwrap();
    drop(held);
    let accepted = verdict(pending).unwrap();
    assert_eq!(verdict(again), Ok(accepted.clone()));
    let Accepted::ThreadStarted(ref thread_id) = accepted else {
        panic!()
    };
    let thread = host.engine.thread(thread_id).unwrap();
    replied(&thread, 1);
    let record = thread.record();
    let turn = &record.session.turns()[0];
    assert_eq!(turn.prompt.as_deref(), Some(""));
    assert_eq!(turn.pictures.len(), 1);
    assert_eq!(turn.pictures[0].file, format!("{}.png", image.receipt.id));
    assert!(record.draft_pictures.is_empty());
    let folder = thread.read(Thread::pictures_folder).unwrap();
    let path = folder.join(&turn.pictures[0].file);
    assert_eq!(fs::read(&path).unwrap(), image.data.as_ref());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    host.restart();
    assert_eq!(
        host.engine.supervised_outcome(&id).map(verdict),
        Some(Ok(accepted))
    );
    assert_eq!(host.received(), 1);
    assert!(path.is_file());
}

#[test]
fn only_the_approved_outside_owner_enables_history_at_creation() {
    use globe_engine::engine::LaunchGrants;

    let mut host = Host::new(&replay(TEXT, &[]));
    let space = host.engine.spaces().remove(0);
    let owner = "mcp:reviewer";
    let launch = |text| SupervisedLaunch {
        text,
        title: "Audit",
        group: None,
        model: Model::default(),
        interaction: Default::default(),
        workspace: WorkspaceChoice::Project,
    };
    let mut created = Vec::new();
    for draft in [true, false] {
        for share in [false, true] {
            let mut id = image_id(&host, &[], true);
            id.launched_by = Some(owner.into());
            let requested = uuid::Uuid::new_v4().to_string();
            if draft {
                id.message = None;
            }
            let start = |history_owner| {
                verdict(if draft {
                    host.engine.launch_outside_draft(
                        &space,
                        &id,
                        launch(""),
                        Some(&requested),
                        None,
                        history_owner,
                    )
                } else {
                    host.engine.launch_supervised_at(
                        &id,
                        launch("Check the changes"),
                        vec![],
                        Some(&requested),
                        None,
                        LaunchGrants {
                            history_owner,
                            output: None,
                        },
                    )
                })
            };
            assert_eq!(
                start(Some("mcp:unrelated")),
                Err(Rejection::SettingsChanged)
            );
            assert!(host.engine.thread(&requested).is_none());
            let receipt = Ok(Accepted::ThreadStarted(requested.clone()));
            assert_eq!(start(share.then_some(owner)), receipt);
            let handle = host.engine.thread(&requested).unwrap();
            if !draft {
                replied(&handle, 1);
            }
            assert_eq!(handle.read(Thread::shares_history), share);
            // Replaying a receipt cannot upgrade a widget owner to history access.
            assert_eq!(start(Some(owner)), receipt);
            assert_eq!(handle.read(Thread::shares_history), share);
            created.push((requested, share));
        }
    }
    host.restart();
    for (id, share) in created {
        assert_eq!(
            host.engine
                .thread(&id)
                .unwrap()
                .read(Thread::shares_history),
            share
        );
    }
    assert_eq!(host.received(), 2);
}

#[test]
fn a_rejected_image_batch_leaves_no_new_files_or_changes_to_the_draft() {
    let host = Host::new(&replay(TEXT, &[]));
    let space = &host.engine.spaces()[0];
    let mut record = Record::new(host.project());
    record
        .session
        .import_exchange("First".into(), "Done".into());
    record.draft = "Local".into();
    let thread = host.engine.adopt(record, Model::default());
    let folder = thread.read(Thread::pictures_folder).unwrap();
    let (first, second) = (uploaded(), uploaded());
    let first_file = folder.join(format!("{}.png", first.receipt.id));
    let taken = format!("{}.png", second.receipt.id);
    thread.save_picture(&taken, b"original".to_vec()).unwrap();
    let batch = vec![first.clone(), second];
    let id = image_id(&host, &batch, false);
    let pending = thread.act_supervised(space, &id, batch, |t, catalog| {
        Ok(SupervisedAction::Send {
            text: "Local",
            model: t.model(catalog),
        })
    });
    assert_eq!(verdict(pending), Err(Rejection::CouldNotSave));
    assert_eq!(fs::read(folder.join(&taken)).unwrap(), b"original");
    assert!(!first_file.exists());

    let id = image_id(&host, std::slice::from_ref(&first), false);
    let pending = thread.act_supervised(space, &id, vec![first], |t, catalog| {
        Ok(SupervisedAction::Queue {
            text: "",
            model: t.model(catalog),
        })
    });
    assert_eq!(verdict(pending), Err(Rejection::TurnEnded));
    assert!(!first_file.exists());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(thread.record().draft, "Local");
    assert!(thread.queue().is_empty());
    assert_eq!(host.received(), 0);
}

#[test]
fn invalid_supervised_images_never_reach_the_archive() {
    let host = Host::new(&replay(TEXT, &[]));
    let mut record = Record::new(host.project());
    record
        .session
        .import_exchange("First".into(), "Done".into());
    let thread = host.engine.adopt(record, Model::default());
    let folder = thread.read(Thread::pictures_folder).unwrap();
    let mut path = uploaded();
    path.receipt.id = "../outside".into();
    let mut size = uploaded();
    size.receipt.size_bytes += 1;
    let mut mime = uploaded();
    mime.receipt.mime_type = "image/jpeg".into();
    let mut dimensions = uploaded();
    dimensions.width = 2577;
    let repeated = uploaded();
    for images in [
        vec![path],
        vec![size],
        vec![mime],
        vec![dimensions],
        vec![repeated.clone(), repeated],
        (0..11).map(|_| uploaded()).collect(),
    ] {
        let id = image_id(&host, &images, false);
        let pending = thread.act_supervised(&host.engine.spaces()[0], &id, images, |t, catalog| {
            Ok(SupervisedAction::Send {
                text: "",
                model: t.model(catalog),
            })
        });
        assert!(matches!(verdict(pending), Err(Rejection::Invalid(_))));
    }
    assert!(!folder.exists());
    assert_eq!(host.received(), 0);
}

#[test]
fn an_unsaved_follow_up_loses_only_its_own_provisional_image() {
    let host = Host::new(&replay(TEXT, &[]));
    let mut record = Record::new(host.project());
    record
        .session
        .import_exchange("First".into(), "Done".into());
    let thread = host.engine.adopt(record, Model::default());
    let folder = thread.read(Thread::pictures_folder).unwrap();
    fs::create_dir_all(folder.with_file_name("meta.json")).unwrap();
    let images = vec![uploaded()];
    let id = image_id(&host, &images, false);
    let pending = thread.act_supervised(&host.engine.spaces()[0], &id, images, |t, catalog| {
        Ok(SupervisedAction::Send {
            text: "",
            model: t.model(catalog),
        })
    });
    assert_eq!(verdict(pending), Err(Rejection::CouldNotSave));
    thread.drain_saves();
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    assert_eq!(host.received(), 0);
}

#[test]
fn the_same_prompt_id_sends_once_even_after_a_restart() {
    let mut host = Host::new(&replay(TEXT, &[RESULT]));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    let first = send(&host, "a", &thread, "What is a git worktree?");
    let again = send(&host, "a", &thread, "What is a git worktree?");
    assert_eq!(verdict(first), Ok(Accepted::Started));
    assert_eq!(verdict(again), Ok(Accepted::Started));
    client.until(|c| !c.text().is_empty());
    // A prompt that waits in the queue is on record too.
    let queued = send(&host, "q", &thread, "And a branch?");
    assert_eq!(verdict(queued), Ok(Accepted::Queued));
    assert_eq!(
        verdict(send(&host, "q", &thread, "And a branch?")),
        Ok(Accepted::Queued)
    );
    assert_eq!(thread.queue().len(), 1);
    assert_eq!(client.turns[0].prompt_id.as_deref(), Some("a"));

    // One that was written down, and then nobody knows.
    let mut lost = Record::new(host.project());
    lost.title = "Lost".into();
    lost.deliveries.push(Delivery {
        id: "u".into(),
        turn: None,
        followup: None,
        cancelled: false,
        asked: Delivered::Prompt,
    });
    History::new(host.dir.path().join("support"))
        .save(&lost)
        .unwrap();

    let id = thread.id().to_owned();
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    assert_eq!(
        verdict(send(&host, "a", &thread, "What is a git worktree?")),
        Ok(Accepted::Started)
    );
    let known = host.engine.outcome("a").map(verdict);
    assert_eq!(known, Some(Ok(Accepted::Started)));
    // The queue came back, and the same id still waits in it once.
    let waiting = host.engine.outcome("q").map(verdict);
    assert_eq!(waiting, Some(Ok(Accepted::Queued)));
    assert_eq!(
        verdict(send(&host, "q", &thread, "And a branch?")),
        Ok(Accepted::Queued)
    );
    assert_eq!(thread.queue().len(), 1);
    assert!(thread.queue().paused());
    let unknown = Some(Err(Rejection::OutcomeUnknown));
    assert_eq!(host.engine.outcome("u").map(verdict), unknown);
    assert_eq!(
        verdict(send(&host, "u", &thread, "Again")),
        Err(Rejection::OutcomeUnknown)
    );
    assert_eq!(host.received(), 1);
}

#[test]
fn a_saved_thread_is_read_when_a_client_wants_it() {
    let mut host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    verdict(send(&host, "a", &thread, "What is a git worktree?")).unwrap();
    client.until(Client::finished);
    let id = thread.id().to_owned();
    let said = client.text();

    // Watched first, as when a phone opens it.
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    assert!(!thread.opened_here());
    assert_eq!(thread.state(), State::Done);
    assert!(thread.watch(None).is_none());
    // Closed, and not answered.
    assert!(thread.opened().recv_blocking().is_err());
    let mut client = Client::new(&thread);
    assert_eq!(client.text(), said);
    assert!(client.finished());
    client.until(|c| c.status.state == State::Done);

    // Prompted first, with nobody watching.
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    let sent = send(&host, "b", &thread, "And a branch?");
    assert_eq!(verdict(sent), Ok(Accepted::Started));
    let mut client = Client::new(&thread);
    assert_eq!(client.turns.len(), 2, "the first turn is still there");
    assert_eq!(client.turns[1].prompt_id.as_deref(), Some("b"));
    client.until(Client::finished);
    host.wait_for_lines(2);
}

#[test]
fn a_prompt_gets_its_answer_when_the_space_closes_before_the_transcript_is_here() {
    let mut host = Host::new(&replay(TEXT, &[]));
    let mut record = Record::new(host.project());
    // Long enough to close the space first.
    let long = "reply ".repeat(4_000_000);
    record.session.import_exchange("Go".into(), long);
    let id = record.id.clone();
    let history = History::new(host.dir.path().join("support"));
    history.save(&record).unwrap();
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    let sent = send(&host, "a", &thread, "And a branch?");
    assert_eq!(thread.preparing(), Some("Opening…"));
    thread.close();
    assert!(matches!(verdict(sent), Err(Rejection::Failed(_))));
    let again = host.engine.outcome("a").map(verdict);
    assert!(matches!(again, Some(Err(Rejection::Failed(_)))));
    assert_eq!(host.received(), 0);
}

#[test]
fn a_transcript_that_cannot_be_read_is_never_saved_over() {
    let mut host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    verdict(send(&host, "a", &thread, "What is a git worktree?")).unwrap();
    client.until(Client::finished);
    let id = thread.id().to_owned();
    host.engine.shutdown();
    let transcripts = host.transcripts();
    let [damaged] = &transcripts[..] else {
        panic!("{transcripts:?}")
    };
    fs::write(damaged, "{").unwrap();

    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    let refused = verdict(send(&host, "b", &thread, "And a branch?"));
    assert!(matches!(refused, Err(Rejection::Failed(_))), "{refused:?}");
    assert!(thread.error().unwrap().contains("read this conversation"));
    assert!(!thread.busy());
    assert!(thread.watch(None).is_none());
    // What the thread is called can still change.
    thread.desk(Action::Rename("Broken".into())).unwrap();
    host.engine.shutdown();
    assert_eq!(fs::read_to_string(damaged).unwrap(), "{");
    assert_eq!(host.received(), 1);
}

#[test]
fn either_client_answers_a_request_and_only_the_first_counts() {
    for desktop_first in [false, true] {
        let host = Host::new(&replay(ALLOW, &[]));
        let thread = host.thread();
        let mut client = Client::new(&thread);
        verdict(send(&host, "p", &thread, "Create hello.txt")).unwrap();
        let id = request(&mut client);
        let engine = &host.engine;
        let answer = |change, answer| verdict(engine.answer(change, thread.id(), &id, answer));
        // Words for a question must not allow a tool.
        let choices = Answer::Choices(vec![vec!["Yes".into()]]);
        assert!(matches!(answer("w", choices), Err(Rejection::Invalid(_))));
        let desk = || {
            let catalog = Catalog::loading();
            thread.desk_with(|t| {
                t.answer(
                    &catalog,
                    &id,
                    Reply::Allow {
                        choices: Vec::new(),
                    },
                )
            })
        };
        if desktop_first {
            desk().unwrap();
            assert_eq!(answer("r", Answer::Allow), Err(Rejection::RequestClosed));
        } else {
            assert_eq!(answer("r", Answer::Allow), Ok(Accepted::Done));
            assert!(matches!(desk(), Err(Refusal::Answering | Refusal::NotOpen)));
            assert_eq!(answer("r", Answer::Allow), Ok(Accepted::Done));
            let late = answer("s", Answer::Deny { message: None });
            assert_eq!(late, Err(Rejection::RequestClosed));
        }
        client.until(Client::finished);
        assert_eq!(client.status.state, State::Done);
        // The prompt and one answer.
        assert_eq!(host.received(), 2);
    }
}

#[test]
fn a_client_that_lost_its_connection_gets_what_it_missed() {
    let host = Host::new(&replay(TEXT, &[(r#""text":" second ("#, "more"), RESULT]));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    verdict(send(&host, "p", &thread, "What is a git worktree?")).unwrap();
    client.until(|c| c.text().ends_with("check out a"));
    let mut missed = Client {
        watch: thread.watch(Some(&client.cursor)).unwrap(),
        ..client
    };
    // A current cursor has missed nothing.
    assert!(matches!(&missed.watch.start, Start::Changes(c) if c.is_empty()));
    // The connection drops, and the reply goes on without it.
    missed.watch = thread.watch(None).unwrap();
    let kept = (missed.turns.clone(), missed.cursor.clone());
    let mut other = Client::new(&thread);
    drop(missed);
    host.release("more");
    host.release("release");
    other.until(Client::finished);
    assert_eq!(other.status.state, State::Done);

    let back = thread.watch(Some(&kept.1)).unwrap();
    let Start::Changes(changes) = &back.start else {
        panic!("the engine still had what was missed");
    };
    let mut client = Client::new(&thread);
    let whole = std::mem::replace(&mut client.turns, kept.0);
    client.apply(changes);
    assert_eq!(client.turns, whole);
    assert_eq!(other.turns, whole);
    assert_eq!(back.cursor, client.cursor);

    let stranger = Cursor {
        run: "another run".into(),
        ..kept.1
    };
    let fresh = thread.watch(Some(&stranger)).unwrap();
    assert!(matches!(fresh.start, Start::Snapshot(turns) if turns.len() == 1));
}

#[test]
fn a_watcher_that_never_reads_is_dropped_and_holds_nothing_up() {
    let lines: Vec<serde_json::Value> = TEXT
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|step: &serde_json::Value| step["dir"] == "out")
        .map(|step: serde_json::Value| step["msg"].clone())
        .collect();
    let event = |name: &str| {
        let found = lines.iter().find(|m| m["event"]["type"] == name);
        found.unwrap().to_string().replace('\'', "'\\''")
    };
    let kind = |name: &str| {
        let found = lines.iter().find(|m| m["type"] == name);
        found.unwrap().to_string().replace('\'', "'\\''")
    };
    let mut delta = lines
        .iter()
        .find(|m| m["event"]["type"] == "content_block_delta")
        .unwrap()
        .clone();
    delta["event"]["delta"]["text"] = "x".into();
    let script = format!(
        "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' '{}' '{}' '{}'\nyes '{delta}' | head -n 50000\nprintf '%s\\n' '{}' '{}'\n",
        kind("system"),
        event("message_start"),
        event("content_block_start"),
        event("content_block_stop"),
        kind("result"),
    );
    let host = Host::new(&script);
    let thread = host.thread();
    let idle = thread.watch(None).unwrap();
    let mut client = Client::new(&thread);
    verdict(send(&host, "p", &thread, "Say x")).unwrap();
    client.until(Client::finished);
    assert_eq!(client.text().len(), 50_000);
    assert!(idle.pushes.len() <= 256);

    // Each of these is news, far more than one watcher may hold.
    for i in 0..300 {
        let error = format!("error {i}");
        thread.feed([Update::Error(error.clone())]);
        client.until(|c| c.status.error == Some(error.clone()));
    }
    while idle.pushes.try_recv().is_ok() {}
    assert!(idle.pushes.is_closed());
    assert!(!client.watch.pushes.is_closed());
}

#[test]
fn quitting_during_a_reply_loses_nothing() {
    quit_with_the_cli_held_at(RESULT);
}

/// The block is still streaming, so only quitting can cut it off.
#[test]
fn quitting_while_text_streams_tells_the_watcher_it_was_cut_off() {
    quit_with_the_cli_held_at((r#""type":"assistant""#, "release"));
}

fn quit_with_the_cli_held_at(hold: (&str, &str)) {
    let host = Host::new(&replay(TEXT, &[hold]));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    verdict(send(&host, "p", &thread, "What is a git worktree?")).unwrap();
    client.until(|c| c.text().contains("worktree"));
    host.engine.shutdown();
    // The watch ends, after what was left.
    while let Ok(push) = client.watch.pushes.recv_blocking() {
        client.apply(&push.changes);
    }
    let saved = host.saved();
    let turn = &saved[0].session.turns()[0];
    assert_eq!(saved[0].prompt_id(0), Some("p"));
    let items: Vec<_> = turn.items.iter().map(Arc::as_ref).cloned().collect();
    assert_eq!(items, client.turns[0].items);
    assert!(items.iter().all(|i| i.state != BlockState::Streaming));
}

#[test]
fn a_desktop_change_holds_back_a_prompt_that_is_on_its_way() {
    let host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    let steps = host.engine.hold_steps();
    let pending = send(&host, "p", &thread, "What is a git worktree?");
    // The desktop picks another model before the prompt leaves.
    thread.desk_with(|t| {
        let model = Model {
            id: Some("haiku".into()),
            ..Model::default()
        };
        t.set_model(&Catalog::loading(), model);
    });
    steps.close();
    assert_eq!(verdict(pending), Err(Rejection::SettingsChanged));
    assert_eq!(
        verdict(send(&host, "p", &thread, "What is a git worktree?")),
        Err(Rejection::SettingsChanged)
    );
    assert!(thread.record().session.turns().is_empty());
    assert!(thread.record().deliveries.is_empty());
    assert_eq!(host.received(), 0);
    // And a client that has not seen the change is told before anything moves.
    assert_eq!(
        verdict(send(&host, "q", &thread, "Again")),
        Err(Rejection::SettingsChanged)
    );
}

#[test]
fn stop_names_a_turn_and_a_held_thread_takes_no_prompt() {
    let host = Host::new(&replay(INTERRUPT, &[]));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    thread.desk_with(|t| t.set_held(true));
    assert_eq!(
        verdict(send(&host, "held", &thread, "Create hello.txt")),
        Err(Rejection::Busy)
    );
    thread.desk_with(|t| t.set_held(false));
    verdict(send(&host, "p", &thread, "Create hello.txt")).unwrap();
    request(&mut client);
    let stop = |change, turn| verdict(host.engine.stop(change, thread.id(), turn));
    assert_eq!(stop("later", 1), Err(Rejection::TurnEnded));
    assert_eq!(stop("s", 0), Ok(Accepted::Done));
    client.until(Client::finished);
    assert_eq!(stop("late", 0), Err(Rejection::TurnEnded));
    assert_eq!(client.status.state, State::Stopped);
    assert!(client.status.unread);
    let read = host.engine.mark_read("m", thread.id());
    assert_eq!(verdict(read), Ok(Accepted::Done));
    client.until(|c| !c.status.unread);
}

#[test]
fn a_thread_one_client_starts_is_there_for_all() {
    let mut host = Host::new(&replay(TEXT, &[]));
    git(&host.project(), &["init", "-b", "main"]);
    git(&host.project(), &["commit", "--allow-empty", "-m", "Base"]);
    let list = host.engine.watch_threads();
    assert!(list.threads.is_empty());
    let feed = host.engine.feed();
    let start = |host: &Host| {
        let text = "What is a git worktree?";
        let pending = host
            .engine
            .start_thread("n", &host.space(), text, settings());
        match verdict(pending) {
            Ok(Accepted::ThreadStarted(id)) => id,
            other => panic!("{other:?}"),
        }
    };
    let id = start(&host);
    assert_eq!(start(&host), id);
    let thread = host.engine.thread(&id).unwrap();
    while let Ok(told) = feed.recv_blocking() {
        if let Feed::Created(created) = told {
            assert_eq!(created.id(), id);
            break;
        }
    }
    let mut client = Client::new(&thread);
    client.until(Client::finished);
    loop {
        match list.changes.recv_blocking().unwrap() {
            ListChange::Thread(listed) if listed.summary.state == State::Done => {
                assert_eq!((listed.id, listed.space), (id.clone(), host.space()));
                break;
            }
            _ => {}
        }
    }
    assert!(thread.record().draft.is_empty());
    // A Git project gives it a folder of its own, where the agent ran.
    let tree = thread.record().worktree().cloned().expect("a worktree");
    assert!(!host.project().join("received").exists());
    assert_ne!(tree.branch, "main");

    host.restart();
    assert_eq!(start(&host), id);
    assert_eq!(host.saved().len(), 1);
}

#[test]
fn a_thread_that_fails_to_start_keeps_its_prompt_and_its_place() {
    let host = Host::new(&replay(TEXT, &[]));
    git(&host.project(), &["init", "-b", "main"]);
    git(&host.project(), &["commit", "--allow-empty", "-m", "Base"]);
    fs::write(host.project().join(".git/worktrees"), "").unwrap();
    let list = host.engine.watch_threads();
    let _feed = host.engine.feed();
    let pending = host
        .engine
        .start_thread("n", &host.space(), "Try this", settings());
    assert!(matches!(verdict(pending), Ok(Accepted::ThreadStarted(_))));
    let failed = loop {
        match list.changes.recv_blocking().unwrap() {
            ListChange::Thread(listed) if listed.summary.state == State::Error => break listed,
            _ => {}
        }
    };
    assert_ne!(failed.active_ms, 0);
    let record = host.engine.thread(&failed.id).unwrap().record();
    assert_eq!(record.draft, "Try this");
}

const MODES: [Permissions; 3] = [Permissions::Manual, Permissions::Auto, Permissions::Bypass];

/// A CLI that answers every prompt it reads once `release` is there, and notes
/// what each launch was given.
fn answering() -> String {
    let mut script = format!(
        "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" >> args\nwhile IFS= read -r line; do\n\
         printf '%s\\n' \"$line\" >> received\n{}\n",
        globe_testing::until("release")
    );
    for line in TEXT.lines() {
        let step: serde_json::Value = serde_json::from_str(line).unwrap();
        if step["dir"] == "out" {
            let message = step["msg"].to_string().replace('\'', "'\\''");
            script.push_str(&format!("printf '%s\\n' '{message}'\n"));
        }
    }
    script.push_str("done\n");
    script
}

/// The mode each launch of [`answering`] was given.
fn launched(host: &Host) -> Vec<String> {
    let args = fs::read_to_string(host.project().join("args")).unwrap();
    let mut words = args.lines();
    std::iter::from_fn(|| {
        words.find(|word| *word == "--permission-mode")?;
        words.next().map(str::to_owned)
    })
    .collect()
}

fn flag(permissions: Permissions) -> String {
    match permissions {
        Permissions::Plan => "plan",
        Permissions::Manual => "manual",
        Permissions::Edits => "acceptEdits",
        Permissions::Auto => "auto",
        Permissions::Bypass => "bypassPermissions",
    }
    .into()
}

fn under(permissions: Permissions) -> Settings {
    Settings {
        permissions,
        ..settings()
    }
}

/// Sends a client's prompt under `asked`, by a client that says it saw `seen`.
fn ask(host: &Host, thread: &ThreadHandle, asked: Permissions, seen: Permissions) -> Verdict {
    let change = format!("ask-{}-{asked:?}-{seen:?}", thread.id());
    let engine = &host.engine;
    let pending = engine.send_prompt(&change, thread.id(), "More", under(asked), &under(seen));
    verdict(pending)
}

/// Every way to ask for another mode than the thread shows is refused, and
/// nothing about the thread moves.
fn only_takes(host: &Host, thread: &ThreadHandle, shown: Permissions) {
    let look = || {
        let record = thread.record();
        let queue = thread.read(|t| (t.queue().len(), t.queue().paused()));
        (
            record.permissions,
            record.model,
            record.session.turns().len(),
            record.deliveries.len(),
            queue,
        )
    };
    let before = look();
    let received = host.received();
    for asked in MODES {
        for seen in MODES {
            if (asked, seen) == (shown, shown) {
                continue;
            }
            // Another model too, which must not be taken on the way.
            let mut wanted = under(asked);
            if asked != shown {
                wanted.model.id = Some("haiku".into());
            }
            let change = format!("no-{}-{shown:?}-{asked:?}-{seen:?}", thread.id());
            let engine = &host.engine;
            let pending = engine.send_prompt(&change, thread.id(), "More", wanted, &under(seen));
            assert_eq!(
                verdict(pending),
                Err(Rejection::SettingsChanged),
                "shown {shown:?}, asked {asked:?}, seen {seen:?}"
            );
        }
    }
    assert_eq!(look(), before, "shown {shown:?}");
    assert_eq!(host.received(), received, "shown {shown:?}");
}

/// A thread whose first prompt a client sent under `mode`, and the CLI has read.
fn started_under(host: &Host, mode: Permissions) -> (ThreadHandle, Client) {
    let thread = host.thread();
    let client = Client::new(&thread);
    let change = format!("first-{}", thread.id());
    let engine = &host.engine;
    let pending = engine.send_prompt(&change, thread.id(), "Go", under(mode), &settings());
    assert_eq!(verdict(pending), Ok(Accepted::Started));
    host.wait_for_lines(1);
    (thread, client)
}

fn answered(turns: usize) -> impl Fn(&Client) -> bool {
    move |client| client.turns.len() == turns && client.finished()
}

#[test]
fn a_client_cannot_change_the_mode_of_a_thread_that_has_started() {
    for mode in MODES {
        let host = Host::new(&answering());
        host.release("release");
        let (thread, mut client) = started_under(&host, mode);
        client.until(answered(1));
        assert_eq!(client.status.permissions, mode);
        only_takes(&host, &thread, mode);
        assert_eq!(ask(&host, &thread, mode, mode), Ok(Accepted::Started));
        client.until(answered(2));
        assert!(launched(&host).iter().all(|launch| *launch == flag(mode)));
    }
}

#[test]
fn a_thread_on_codex_cannot_be_set_to_plan_first() {
    let host = Host::new(&answering());
    let thread = host.thread();
    let choose = || {
        let plan = Action::ChangePermissionsAtTheComputer(Permissions::Plan);
        thread.desk(plan).unwrap();
        thread.record().permissions
    };
    thread
        .desk(Action::SetModel(Model {
            provider: Provider::Codex,
            ..Model::default()
        }))
        .unwrap();
    assert_eq!(choose(), Permissions::Manual);
    thread.desk(Action::SetModel(Model::default())).unwrap();
    assert_eq!(choose(), Permissions::Plan);
}

/// A phone has no word for a plan, so it is told Manual. What it sends goes to an
/// agent that plans.
#[test]
fn a_client_can_write_to_a_thread_that_plans_first() {
    let host = Host::new(&answering());
    let thread = host.thread();
    let mut client = Client::new(&thread);
    thread.desk_with(|t| t.record_mut().permissions = Permissions::Plan);
    let manual = Permissions::Manual;
    assert_eq!(ask(&host, &thread, manual, manual), Ok(Accepted::Started));
    client.until(|c| c.status.state == State::Running);
    let refused = Err(Rejection::SettingsChanged);
    assert_eq!(ask(&host, &thread, Permissions::Auto, manual), refused);
    let pending = {
        let (asked, seen) = (settings(), settings());
        let engine = &host.engine;
        engine.send_prompt("second", thread.id(), "And then?", asked, &seen)
    };
    assert_eq!(verdict(pending), Ok(Accepted::Queued));
    host.release("release");
    client.until(answered(2));
    assert_eq!(thread.record().permissions, Permissions::Plan);
    assert_eq!(launched(&host), [flag(Permissions::Plan)]);
}

/// The thread was to plan first until somebody chose a Codex model, so it asks now. A
/// client reads that, and picks Claude Code again.
#[test]
fn a_client_never_brings_back_a_mode_that_it_was_not_told_of() {
    let host = Host::new(&answering());
    let thread = host.thread();
    thread.desk_with(|t| t.record_mut().permissions = Permissions::Plan);
    let codex = Model {
        provider: Provider::Codex,
        ..Model::default()
    };
    thread.desk(Action::SetModel(codex.clone())).unwrap();
    assert_eq!(thread.record().permissions, Permissions::Manual);
    let seen = Settings {
        model: codex,
        ..thread.read(|t| under(t.record().permissions))
    };
    let sent = host
        .engine
        .send_prompt("back", thread.id(), "More", settings(), &seen);
    assert_eq!(verdict(sent), Ok(Accepted::Started));
    host.release("release");
    replied(&thread, 1);
    assert_eq!(launched(&host), [flag(Permissions::Manual)]);
}

/// It has no word for the mode, and mustn't read that it answers each request.
#[test]
fn a_client_hears_that_edits_run_without_asking() {
    let host = Host::new(&answering());
    let thread = host.thread();
    let allowed = |t: &ThreadHandle| Client::new(t).status.allowed_for_session;
    assert!(!allowed(&thread));
    thread.desk_with(|t| t.record_mut().permissions = Permissions::Edits);
    assert!(allowed(&thread));
}

#[test]
fn a_client_queues_only_under_the_mode_the_thread_shows() {
    for mode in MODES {
        let host = Host::new(&answering());
        let (thread, mut client) = started_under(&host, mode);
        client.until(|c| c.status.state == State::Running);
        only_takes(&host, &thread, mode);
        assert_eq!(ask(&host, &thread, mode, mode), Ok(Accepted::Queued));
        host.release("release");
        client.until(answered(2));
        assert_eq!(launched(&host), [flag(mode)]);
    }
}

#[test]
fn after_the_desktop_switches_a_thread_a_client_gets_only_the_new_mode() {
    for (from, to) in MODES.into_iter().flat_map(|a| MODES.map(|b| (a, b))) {
        if from == to {
            continue;
        }
        for during_the_reply in [false, true] {
            let host = Host::new(&answering());
            if !during_the_reply {
                host.release("release");
            }
            let (thread, mut client) = started_under(&host, from);
            match during_the_reply {
                true => client.until(|c| c.status.state == State::Running),
                false => client.until(answered(1)),
            }
            let chosen = thread.desk(Action::ChangePermissionsAtTheComputer(to));
            chosen.unwrap();
            // The client hears what the next prompt runs with, and also what the
            // reply that still runs was started with.
            let running = during_the_reply.then_some(from);
            client.until(|c| c.status.permissions == to);
            assert_eq!(client.status.running_permissions, running);
            only_takes(&host, &thread, to);
            let sent = match during_the_reply {
                true => Accepted::Queued,
                false => Accepted::Started,
            };
            assert_eq!(ask(&host, &thread, to, to), Ok(sent));
            host.release("release");
            client.until(answered(2));
            client.until(|c| c.status.running_permissions.is_none());
            assert_eq!(launched(&host), [flag(from), flag(to)]);
        }
    }
}

fn launches(host: &Host) -> usize {
    let launches = fs::read_to_string(host.project().join("launches"));
    launches.map_or(0, |launches| launches.lines().count())
}

fn holds_a_grant(thread: &ThreadHandle) -> bool {
    thread.read(|t| !t.allowed().is_empty())
}

/// The person at the computer allows the open request for the session.
fn grant(thread: &ThreadHandle, client: &mut Client) {
    let request = request(client);
    let allow = Action::AllowForSessionAtTheComputer { request };
    thread.desk(allow).unwrap();
    client.until(|c| c.status.allowed_for_session);
    assert!(holds_a_grant(thread));
}

/// A thread whose agent holds a grant and has no reply to finish.
fn granted(host: &Host) -> (ThreadHandle, Client) {
    host.release("release");
    let (thread, mut client) = started_under(host, Permissions::Manual);
    grant(&thread, &mut client);
    client.until(answered(1));
    assert!(holds_a_grant(&thread));
    (thread, client)
}

fn submit(thread: &ThreadHandle, text: &str) {
    thread.desk(Action::Submit(text.into())).unwrap();
}

#[test]
fn a_clients_allow_is_for_one_request_even_when_a_grant_is_offered() {
    let host = Host::new(&offering());
    host.release("release");
    let (thread, mut client) = started_under(&host, Permissions::Manual);
    let id = request(&mut client);
    let engine = &host.engine;
    let pending = engine.answer("yes", thread.id(), &id, Answer::Allow);
    assert_eq!(verdict(pending), Ok(Accepted::Done));
    client.until(answered(1));
    let received = fs::read_to_string(host.project().join("received")).unwrap();
    let sent = received.lines().last().unwrap();
    assert!(sent.contains(r#""behavior":"allow""#), "{sent}");
    assert!(!sent.contains("updatedPermissions"), "{sent}");
    assert!(!holds_a_grant(&thread));
    assert!(!client.status.allowed_for_session);
    // The same request again is asked again, of the same process.
    submit(&thread, "Once more");
    client.until(|c| c.status.request.is_some());
    assert_eq!(launches(&host), 1);

    // With nothing offered there is nothing to grant, and the request stays.
    let allow = Action::Answer {
        request: request(&mut client),
        reply: Reply::Allow {
            choices: Vec::new(),
        },
    };
    thread.desk(allow).unwrap();
    client.until(answered(2));
    submit(&thread, "plain");
    client.until(|c| c.status.request.is_some());
    let id = request(&mut client);
    let allow = Action::AllowForSessionAtTheComputer {
        request: id.clone(),
    };
    assert_eq!(thread.desk(allow), Err(Refusal::NotOpen));
    assert_eq!(thread.read(|t| t.request_id()), Some(id));
    assert!(!holds_a_grant(&thread));
}

/// Agreeing to a plan with leave to edit is for that plan, and not for what was
/// written to get a plan of its own.
#[test]
fn leave_to_edit_for_a_plan_is_not_for_what_waits() {
    const PLAN: &str = include_str!("../../../fixtures/claude-code/plan.jsonl");
    for with_edits in [false, true] {
        let mut script = replay(PLAN, &[]);
        script.push_str("read -r line || :\n");
        let host = Host::new(&script);
        let thread = host.thread();
        thread.desk_with(|t| t.record_mut().permissions = Permissions::Plan);
        submit(&thread, "Date the notes. Show me a plan first.");
        until(&thread, |t| t.request_id().is_some());
        thread.desk_with(|t| t.enqueue(&Catalog::loading(), "Then this").unwrap());
        let request = thread.request_id().unwrap();
        let first = request.clone();
        let choices = Vec::new();
        let answer = match with_edits {
            true => Action::AllowForSessionAtTheComputer { request },
            false => Action::Answer {
                request,
                reply: Reply::Allow { choices },
            },
        };
        thread.desk(answer).unwrap();
        until(&thread, |t| t.request_id().is_none_or(|next| next != first));
        thread.read(|t| {
            assert_eq!(t.record().permissions, Permissions::Manual);
            assert_eq!(t.queue().paused(), with_edits);
        });
    }
}

/// Its hooks and MCP servers are programs that run beside an idle agent.
#[test]
fn switching_the_users_setup_off_ends_an_idle_agent_that_has_it() {
    let host = Host::new(&answering());
    host.release("release");
    let using = |own| {
        let mut catalog = Catalog::loading();
        catalog.set_own(own);
        host.engine.set_models(catalog);
    };
    using(Own::All);
    let (thread, mut client) = started_under(&host, Permissions::Manual);
    client.until(answered(1));
    let runs = || thread.read(|t| t.agent().is_some());
    using(Own::All);
    assert!(runs());
    using(Own::Nothing);
    assert!(!runs());
}

#[test]
fn a_grant_ends_with_the_agents_process() {
    type End = fn(&Host, &ThreadHandle);
    let ends: [(&str, End); 6] = [
        ("ask again", |_, thread| {
            thread.desk(Action::AskAgain).unwrap();
        }),
        ("settle", |_, thread| {
            thread.desk(Action::ToggleSettled).unwrap();
        }),
        ("start fresh", |_, thread| {
            thread.desk(Action::StartFresh(0)).unwrap();
        }),
        ("permissions", |_, thread| {
            let auto = Action::ChangePermissionsAtTheComputer(Permissions::Auto);
            thread.desk(auto).unwrap();
        }),
        // These two end it with the next prompt, or after it.
        ("another model", |_, thread| {
            let model = Model {
                id: Some("haiku".into()),
                ..Model::default()
            };
            thread.desk(Action::SetModel(model)).unwrap();
            // The agent that has it still runs.
            assert!(holds_a_grant(thread));
            submit(thread, "again");
        }),
        ("exit", |_, thread| {
            submit(thread, "leave");
        }),
    ];
    for (name, end) in ends {
        let host = Host::new(&offering());
        let (thread, mut client) = granted(&host);
        end(&host, &thread);
        // With a deadline, so that a grant that stays fails here and by name.
        let asked = Instant::now();
        while holds_a_grant(&thread) {
            assert!(asked.elapsed() < Duration::from_secs(30), "{name}");
            std::thread::sleep(Duration::from_millis(5));
        }
        client.until(|c| !c.status.allowed_for_session);
        if matches!(name, "another model" | "exit") {
            continue;
        }
        submit(&thread, "again");
        client.until(|c| c.status.request.is_some());
        assert_eq!(launches(&host), 2, "{name}");
        assert!(!holds_a_grant(&thread), "{name}");
    }
}

#[test]
fn quitting_leaves_no_grant() {
    let host = Host::new(&offering());
    let (thread, _client) = granted(&host);
    host.engine.shutdown();
    assert!(!holds_a_grant(&thread));
    let saved = files(&host.dir.path().join("support"));
    // The thread is among them, with its prompt.
    assert!(
        saved.iter().any(|text| text.contains(r#""Go""#)),
        "{saved:?}"
    );
    assert!(!saved.iter().any(|text| text.contains("git commit *")));
}

/// The text of every file under `folder`.
fn files(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .unwrap()
        .flat_map(|entry| {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => files(&path),
                false => vec![String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned()],
            }
        })
        .collect()
}

/// The reply that runs keeps what it was given, and the next one does not.
#[test]
fn a_change_of_permissions_during_a_reply_forgets_grants_even_when_changed_back() {
    for changes_first in [false, true] {
        for back in [false, true] {
            let host = Host::new(&offering());
            let (thread, mut client) = started_under(&host, Permissions::Manual);
            client.until(|c| c.status.request.is_some());
            let change = |mode| {
                let action = Action::ChangePermissionsAtTheComputer(mode);
                thread.desk(action).unwrap();
            };
            if changes_first {
                change(Permissions::Auto);
            }
            grant(&thread, &mut client);
            if !changes_first {
                change(Permissions::Auto);
            }
            if back {
                change(Permissions::Manual);
            }
            assert!(holds_a_grant(&thread));
            host.release("release");
            client.until(answered(1));
            // Changed once before the grant and never since, the grant is newer
            // than the change, and ends because the mode is not the thread's.
            let held = holds_a_grant(&thread) || client.status.allowed_for_session;
            assert!(!held, "changes first {changes_first}, back {back}");
        }
    }
}

fn git(path: &Path, args: &[&str]) {
    let status = Command::new("/usr/bin/git")
        .current_dir(path)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
        ])
        .args([
            "-c",
            "user.name=Globe",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

/// Waits until this holds for a thread that the desktop follows.
#[track_caller]
fn until(thread: &ThreadHandle, done: impl Fn(&Thread) -> bool) {
    use futures_lite::FutureExt;
    let wake = thread.wake();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !thread.read(&done) {
        let changed = async_io::block_on(async { wake.recv().await.is_ok() }.or(async {
            async_io::Timer::at(deadline).await;
            false
        }));
        if !changed || Instant::now() >= deadline {
            assert!(
                thread.read(&done),
                "still waiting at {:?} after {} turns, last error {:?}",
                thread.state(),
                thread.read(|t| t.record().session.turns().len()),
                thread.read(|t| t.error().map(str::to_owned))
            );
            return;
        }
    }
}

/// Waits for this many replies that ended well.
fn replied(thread: &ThreadHandle, count: usize) {
    until(thread, |t| {
        assert_eq!(t.error(), None);
        t.record().session.turns().len() == count && !t.busy() && t.state() != State::Saving
    });
    assert_eq!(thread.state(), State::Done);
}

fn branch(thread: &ThreadHandle) -> String {
    thread.read(|t| t.branch_name().unwrap().to_owned())
}

/// A project in Git, and an agent that runs `work` after reading the prompt.
fn in_git(work: &str) -> Host {
    let host = Host::new(&common::on_prompt(TEXT, work));
    git(&host.project(), &["init", "-b", "main"]);
    git(&host.project(), &["config", "user.name", "Globe"]);
    git(
        &host.project(),
        &["config", "user.email", "test@example.invalid"],
    );
    git(&host.project(), &["commit", "--allow-empty", "-m", "Base"]);
    host
}

#[test]
fn comparison_retries_only_the_failed_draft_on_the_reviewed_commit_after_restart() {
    let mut host = in_git(
        r#"git rev-parse HEAD > launched-at
printf '%s\n' "$*" >> launches"#,
    );
    host.engine.set_models(Catalog::sample());
    let pin = git::comparison_pin(&host.project()).unwrap();
    let first = host.thread();
    let second = host.thread();
    let blocker = host.dir.path().join("support/worktrees").join(second.id());
    fs::create_dir_all(&blocker).unwrap();
    fs::write(blocker.join("keep"), "occupied").unwrap();
    first
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Auto))
        .unwrap();
    first
        .desk(comparison(&pin, "opus", "Compare this"))
        .unwrap();
    second
        .desk(comparison(&pin, "sonnet", "Compare this"))
        .unwrap();
    replied(&first, 1);
    until(&second, |t| !t.busy());
    assert!(second.error().is_some());
    assert!(second.record().unsent());
    assert_eq!(second.record().draft, "Compare this");
    assert_eq!(
        fs::read_to_string(blocker.join("keep")).unwrap(),
        "occupied"
    );
    assert!(second.read(|t| t.workspace().is_none()));
    assert!(second.desk(Action::OpenFolder).is_err());
    assert!(
        second
            .desk(Action::CreateWorktree {
                branch: "elsewhere".into(),
                base: None
            })
            .is_err()
    );
    let first_root = first.read(Thread::working_directory);
    let second_id = second.id().to_owned();
    drop((first, second));
    host.restart();
    host.engine.set_models(Catalog::sample());
    let second = host.engine.thread(&second_id).unwrap();
    assert!(second.read(|t| t.comparison_pin() == Some(&pin)));
    assert_eq!(second.record().draft, "Compare this");
    assert_eq!(second.choice().id.as_deref(), Some("sonnet"));
    assert_eq!(second.record().permissions, Permissions::Manual);
    let seen = Settings {
        model: second.choice(),
        effort: Some("high".into()),
        permissions: Permissions::Manual,
    };
    let changed = Settings {
        permissions: Permissions::Auto,
        ..seen.clone()
    };
    let remote = host
        .engine
        .send_prompt("remote", &second_id, "different", changed, &seen);
    assert_eq!(verdict(remote), Err(Rejection::Busy));
    assert_eq!(second.record().permissions, Permissions::Manual);
    assert_eq!(second.record().draft, "Compare this");
    fs::rename(&blocker, blocker.with_extension("moved")).unwrap();
    git(&host.project(), &["commit", "--allow-empty", "-m", "Newer"]);
    submit(&second, "Compare this");
    replied(&second, 1);
    let second_root = second.read(Thread::working_directory);
    assert_ne!(first_root, second_root);
    assert!(second.read(|t| t.comparison_pin().is_none()));
    assert!(second.record().draft.is_empty());
    for (root, model) in [(&first_root, "opus"), (&second_root, "sonnet")] {
        assert_ne!(root, &host.project());
        assert_eq!(
            fs::read_to_string(root.join("launched-at")).unwrap().trim(),
            pin.commit
        );
        let launches = fs::read_to_string(root.join("launches")).unwrap();
        assert_eq!(launches.lines().count(), 1);
        assert!(launches.contains(&format!("--model {model}")));
        assert!(launches.contains("--effort high"));
        assert!(launches.contains("--permission-mode manual"));
        assert!(
            fs::read_to_string(root.join("received"))
                .unwrap()
                .contains("Compare this")
        );
    }
    assert!(!host.project().join("received").exists());
}

fn comparison(pin: &git::Pin, model: &str, message: impl Into<Message>) -> Action {
    Action::SubmitComparison {
        message: message.into(),
        model: Model {
            provider: Provider::Claude,
            id: Some(model.into()),
            backend: None,
        },
        effort: Some("high".into()),
        pin: pin.clone(),
    }
}

#[test]
fn comparison_refuses_attachments_stale_choices_and_a_second_launch() {
    let host = in_git("");
    host.engine.set_models(Catalog::sample());
    let pin = git::comparison_pin(&host.project()).unwrap();
    let thread = host.thread();
    let picture = Picture {
        file: "photo.png".into(),
        document: None,
        width: 1,
        height: 1,
    };
    let with_picture = Message {
        text: "See this".into(),
        pictures: vec![picture],
    };
    for invalid in [
        with_picture,
        "See @\"/my thread/pasted/pasted-1.txt\"".into(),
        "  ".into(),
    ] {
        assert!(thread.desk(comparison(&pin, "opus", invalid)).is_err());
    }
    assert_eq!(
        thread.desk(comparison(&pin, "unlisted", "Review")),
        Err(Refusal::SettingsChanged)
    );
    thread
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
        .unwrap();
    assert_eq!(
        thread.desk(comparison(&pin, "opus", "Review")),
        Err(Refusal::SettingsChanged)
    );
    thread
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
        .unwrap();
    thread.desk(Action::KeepDraft("Updated".into())).unwrap();
    assert_eq!(
        thread.desk(comparison(&pin, "opus", "Earlier")),
        Err(Refusal::Outdated)
    );
    assert!(thread.read(Thread::can_compare));
    assert!(thread.record().worktree().is_none());
    let steps = host.engine.hold_steps();
    let action = comparison(&pin, "opus", "Updated");
    thread.desk(action.clone()).unwrap();
    assert!(thread.desk(action.clone()).is_err());
    assert!(thread.desk(Action::Enqueue("Duplicate".into())).is_err());
    assert!(!thread.can_queue());
    // The alias still exists and the effort still fits, but it runs another model.
    let mut models = host.engine.models();
    let model = thread.choice();
    let (group, _) = models.listed(&model).unwrap();
    let mut changed = group.clone();
    let opus = changed
        .entries
        .iter_mut()
        .find(|entry| entry.id == "opus")
        .unwrap();
    opus.resolved = "another-version".into();
    models.accept(Provider::Claude, Ok(vec![changed]));
    host.engine.set_models(models);
    steps.close();
    until(&thread, |t| !t.busy());
    assert!(thread.error().is_some());
    assert!(thread.record().unsent());
    assert_eq!(thread.record().draft, "Updated");
    assert!(thread.record().worktree().is_some());
    assert!(thread.read(|t| t.comparison_pin() == Some(&pin)));
    host.engine.set_models(Catalog::sample());
    thread
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
        .unwrap();
    assert!(thread.desk(Action::Submit("Updated".into())).is_err());
    thread
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
        .unwrap();
    let root = thread.read(Thread::working_directory);
    git(&root, &["commit", "--allow-empty", "-m", "Moved"]);
    submit(&thread, "Updated");
    until(&thread, |t| !t.busy());
    assert!(thread.error().is_some());
    assert!(!root.join("received").exists());
    assert!(!host.project().join("received").exists());
    assert!(thread.desk(action).is_err());
}

#[test]
fn comparison_waits_for_its_draft_to_be_saved_and_never_retries_by_itself() {
    let host = in_git("");
    host.engine.set_models(Catalog::sample());
    let pin = git::comparison_pin(&host.project()).unwrap();
    let thread = host.thread();
    let pictures = thread.read(Thread::pictures_folder).unwrap();
    let folder = pictures.parent().unwrap();
    fs::create_dir_all(folder.parent().unwrap()).unwrap();
    fs::write(folder, "occupied").unwrap();
    thread.desk(comparison(&pin, "opus", "Review")).unwrap();
    until(&thread, |t| !t.busy());
    assert!(thread.read(|t| t.save_error().is_some()));
    assert_eq!(thread.record().draft, "Review");
    assert!(thread.read(|t| t.comparison_pin() == Some(&pin)));
    fs::rename(folder, host.dir.path().join("moved")).unwrap();
    until(&thread, |t| t.save_error().is_none());
    assert_eq!(host.saved().remove(0).draft, "Review");
    assert!(thread.record().worktree().is_none());
    assert!(
        !host
            .dir
            .path()
            .join("support/worktrees")
            .join(thread.id())
            .exists()
    );
    assert!(!host.project().join("received").exists());
    submit(&thread, "Review");
    replied(&thread, 1);
}

#[test]
fn comparison_never_falls_back_to_the_project_when_git_disappears() {
    let host = in_git("");
    host.engine.set_models(Catalog::sample());
    let pin = git::comparison_pin(&host.project()).unwrap();
    let thread = host.thread();
    fs::rename(host.project().join(".git"), host.project().join("missing")).unwrap();
    thread.desk(comparison(&pin, "opus", "Review")).unwrap();
    until(&thread, |t| !t.busy());
    assert!(thread.error().is_some());
    assert!(thread.read(|t| t.workspace().is_none()));
    assert_eq!(thread.record().draft, "Review");
    assert!(!host.project().join("received").exists());
    fs::rename(host.project().join("missing"), host.project().join(".git")).unwrap();
    submit(&thread, "Review");
    replied(&thread, 1);
    assert!(!host.project().join("received").exists());
    assert_eq!(
        thread.desk(comparison(&pin, "opus", "Another")),
        Err(Refusal::Outdated)
    );
}

#[test]
fn a_thread_goes_on_wherever_its_agent_took_the_branch() {
    let mut host = in_git(
        "[ -e ../moved ] || { git switch -q -c feature/x; git commit -q --amend --allow-empty -m New; }",
    );
    let thread = host.thread();
    submit(&thread, "Fix the login timeout, please");
    until(&thread, |t| t.branch_name().is_some());
    let named = format!("globe/fix-the-login-timeout-please-{}", &thread.id()[..4]);
    assert_eq!(branch(&thread), named);
    // Told when the reply ends, without another prompt.
    until(&thread, |t| t.branch_name() == Some("feature/x"));
    replied(&thread, 1);
    let root = thread.read(|t| t.working_directory());
    git(&root, &["switch", "--detach"]);
    fs::write(root.join("../moved"), "").unwrap();
    submit(&thread, "And the logout");
    replied(&thread, 2);
    assert_eq!(branch(&thread), "feature/x");
    drop(thread);
    host.restart();
    let saved = host.saved().remove(0);
    assert_eq!(saved.worktree().unwrap().branch, "feature/x");
}

#[test]
fn a_project_without_a_commit_is_worked_in_directly() {
    let host = Host::new(&replay(TEXT, &[]));
    git(&host.project(), &["init", "-b", "main"]);
    let thread = host.thread();
    thread.desk(Action::LookForRepository).unwrap();
    assert!(thread.read(|t| t.awaits_commit() && !t.repository()));
    submit(&thread, "Start a project");
    replied(&thread, 1);
    assert!(host.project().join("received").exists());
    assert!(thread.record().worktree().is_none());

    git(&host.project(), &["commit", "--allow-empty", "-m", "Base"]);
    let next = host.thread();
    submit(&next, "Go on");
    replied(&next, 1);
    assert!(next.record().worktree().is_some());
    // The first thread keeps the folder it has worked in.
    submit(&thread, "And here");
    replied(&thread, 2);
    assert!(thread.record().worktree().is_none());
}

/// Opening a terminal checks the folder, and the reply can end meanwhile.
#[test]
fn a_queued_prompt_waits_for_a_tool_that_opens_and_then_goes() {
    let host = in_git("");
    let once = replay(TEXT, &[RESULT]);
    let always = once.replacen("set -eu\n", "set -eu\nwhile :; do\n", 1) + "done\n";
    globe_testing::script(&host.dir.path().join("held"), &always);
    let thread = host.thread();
    thread.use_program(host.dir.path().join("held"));
    submit(&thread, "First");
    until(&thread, |t| t.record().session.turn_open());
    submit(&thread, "Second");
    let steps = host.engine.hold_steps();
    thread.desk(Action::OpenFolder).unwrap();
    let root = thread.read(|t| t.working_directory());
    fs::write(root.join("release"), "").unwrap();
    until(&thread, |t| !t.record().session.turn_open());
    assert!(!thread.queue().paused());
    steps.close();
    replied(&thread, 2);
}

/// Hold the next prompt at its archive save, before its workspace check.
fn queued_after_first(host: &Host) -> (ThreadHandle, async_channel::Sender<()>) {
    let program = host.dir.path().join("held");
    globe_testing::script(&program, &common::talker(&host.project()));
    let thread = host.thread();
    thread.use_program(program);
    submit(&thread, "First");
    until(&thread, |t| t.record().session.turn_open());
    fs::write(thread.read(Thread::working_directory).join("notes"), "x\n").unwrap();
    submit(&thread, "Second");
    let held = host.engine.hold_steps();
    host.release("go");
    until(&thread, |t| {
        !t.record().session.turn_open() && t.queue().sending()
    });
    (thread, held)
}

#[test]
fn cancelling_a_queued_prompt_keeps_the_previous_replys_files() {
    for checking in [false, true] {
        let host = if checking {
            slow_snapshot()
        } else {
            in_git("")
        };
        let (thread, held) = queued_after_first(&host);
        if checking {
            let recording = thread.state();
            held.try_send(()).unwrap();
            until(&thread, |t| t.state() != recording);
        }
        thread.desk(Action::Stop).unwrap();
        drop(held);
        replied(&thread, 1);
        assert_eq!(thread.read(|t| t.can_fork_after(0)), Ok(()));
    }
}

#[test]
fn draining_during_a_queued_save_never_starts_the_next_reply() {
    let host = in_git("");
    let (thread, held) = queued_after_first(&host);
    until(&thread, |t| t.can_fork_after(0).is_ok());
    host.engine.drain();
    drop(held);
    until(&thread, |t| !t.busy());
    assert_eq!(thread.record().turn_count(), 1);
    assert!(thread.queue().paused());
}

/// As after an install, which ends with new model lists.
#[test]
fn an_agent_that_arrived_is_not_called_missing_any_more() {
    let host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    let says = |why: &str| {
        let error = format!("{why} You can set it up under {ACCOUNTS}.");
        let _ = thread.desk(Action::FailFolder(error));
        let _ = thread.take_news();
        host.engine.set_models(host.engine.models());
        (thread.error().is_some(), thread.take_news().changed)
    };
    assert_eq!(says("Claude Code isn’t installed."), (false, true));
    assert_eq!(says("Codex isn’t installed."), (false, true));
    assert_eq!(says("Something else is wrong."), (true, false));
}

#[test]
fn a_thread_gets_its_deleted_folder_back() {
    let host = in_git("");
    let thread = host.thread();
    submit(&thread, "修复登录");
    replied(&thread, 1);
    // No word of it fits a branch name, so the id stands alone.
    assert_eq!(branch(&thread), format!("globe/{}", &thread.id()[..8]));
    let root = thread.read(|t| t.working_directory());
    // Nobody has told Globe of the new name yet.
    git(&root, &["branch", "-m", "tidy/name"]);
    fs::remove_dir_all(&root).unwrap();
    submit(&thread, "Go on");
    until(&thread, |t| t.error().is_some());
    assert!(thread.read(|t| t.folder_gone()));
    assert_eq!(thread.record().session.turns().len(), 1);
    thread.desk(Action::RecreateFolder).unwrap();
    until(&thread, |t| !t.busy());
    assert!(thread.read(|t| !t.folder_gone() && t.error().is_none()));
    assert_eq!(branch(&thread), "tidy/name");
    submit(&thread, "Go on");
    replied(&thread, 2);
    assert!(root.join("received").exists());
}

/// Claude Code reads such a file without a question only beside its own thread.
#[test]
fn a_new_thread_from_there_gets_the_long_text_of_the_prompt() {
    let host = in_git("");
    let thread = host.thread();
    let path = thread.save_pasted("a long log").unwrap();
    submit(&thread, &format!("Why? @\"{}\"", path.display()));
    replied(&thread, 1);
    let new = go_back(&host, &thread, 0);
    let (_, rest) = new.draft.split_once("@\"").unwrap();
    let named = Path::new(rest.trim_end_matches('"'));
    assert_ne!(named, path);
    assert!(named.to_str().unwrap().contains(&new.id));
    assert_eq!(fs::read_to_string(named).unwrap(), "a long log");
}

/// The agent adds a line to a file that nobody commits.
#[test]
fn a_deleted_folder_comes_back_with_the_newest_files_that_were_kept_or_none() {
    let host = in_git("echo x >> notes");
    let thread = host.thread();
    let again = |thread: &ThreadHandle| {
        let root = thread.read(|t| t.working_directory());
        fs::remove_dir_all(&root).unwrap();
        thread.desk(Action::RecreateFolder).unwrap();
        until(thread, |t| !t.busy());
        assert_eq!(thread.error(), None);
        root
    };
    for (i, prompt) in ["First", "Second"].into_iter().enumerate() {
        // After the first message, everything is new since then.
        assert!(thread.read(|t| t.look_back().is_none()));
        submit(&thread, prompt);
        replied(&thread, i + 1);
    }
    let then = thread.read(Thread::look_back).unwrap();
    assert_eq!(then.said, None);
    let copy = thread.read(Thread::target).unwrap();
    let since = git::since(&copy, &then.kept, &then.stores, &Stop::default()).unwrap();
    let notes = since.iter().find(|file| file.path == Path::new("notes"));
    let notes = notes.unwrap().lines.unwrap();
    assert_eq!(
        (notes.added, notes.removed),
        (1, 0),
        "the first line is older"
    );
    // Also what the last reply did.
    until(&thread, Thread::kept_last_reply);
    let root = again(&thread);
    assert_eq!(runs(&thread), 2);

    // A new thread from there has them too, before it has sent anything.
    let new = go_back(&host, &thread, 1);
    let new = host.engine.adopt(new, Model::default());
    again(&new);
    assert_eq!(runs(&new), 1);

    // Nothing could be kept before the last message. What was kept before that is older
    // than the work.
    git(&root, &["init", "nested"]);
    submit(&thread, "Third");
    replied(&thread, 3);
    assert!(thread.read(|t| t.last_kept().is_none()));
    again(&thread);
    assert!(!root.join("notes").exists());
}

#[test]
fn what_a_full_disk_refused_is_saved_as_soon_as_it_can_be() {
    let host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    submit(&thread, "First");
    replied(&thread, 1);
    // The folder is there once the first save is done.
    thread.drain_saves();
    let folder = thread.read(|t| t.pictures_folder().unwrap());
    let folder = folder.parent().unwrap().to_owned();
    let allow = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o500);
    let _ = thread.desk(Action::Rename("Renamed".into()));
    until(&thread, |t| t.save_error().is_some());
    assert!(host.engine.holds_unwritten());
    // Nothing more happens in the thread, and nobody presses Retry.
    allow(0o700);
    until(&thread, |t| t.save_error().is_none());
    assert!(!host.engine.holds_unwritten());
    assert!(host.saved().iter().any(|record| record.title == "Renamed"));
}

#[test]
fn stopping_a_checkout_sends_nothing_and_the_next_try_works() {
    let host = in_git("");
    let project = host.project();
    let started = host.dir.path().join("started");
    let release = host.dir.path().join("release");
    fs::write(project.join(".gitattributes"), "slow filter=slow\n").unwrap();
    fs::write(project.join("slow"), "slow\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-m", "Slow"]);
    let smudge = format!(
        "touch '{}'; {}; cat",
        started.display(),
        globe_testing::until(&format!("'{}'", release.display()))
    );
    git(&project, &["config", "filter.slow.smudge", &smudge]);
    let thread = host.thread();
    let other = host.thread();
    submit(&thread, "Try this");
    while !started.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    // A slow checkout holds up nothing that another thread saves.
    other
        .desk(Action::Rename("Saved meanwhile".into()))
        .unwrap();
    while !host.saved().iter().any(|r| r.title == "Saved meanwhile") {
        std::thread::sleep(Duration::from_millis(10));
    }
    thread.desk(Action::Stop).unwrap();
    until(&thread, |t| !t.busy());
    assert_eq!(thread.error(), None);
    assert!(thread.record().worktree().is_none());
    assert!(thread.record().session.turns().is_empty());
    fs::write(&release, "").unwrap();
    submit(&thread, "Try this");
    replied(&thread, 1);
}

#[test]
fn a_checkout_that_ends_before_the_stop_reaches_it_is_kept() {
    let host = in_git("");
    let archive = host.engine.archive();
    let mut thread = Thread::new(Record::new(host.project()), archive, Model::default());
    thread.use_program(host.dir.path().join("replay"));
    let catalog = Catalog::loading();
    thread.submit(&catalog, "Do not send").unwrap();
    let make = thread.take_effects().into_iter().find_map(|e| match e {
        Effect::Create(make) => Some(make),
        _ => None,
    });
    let made = make.expect("a checkout")();
    thread.stop().unwrap();
    thread.created(made);
    // It is on record before anything else may happen there.
    let effects = thread.take_effects();
    assert!(effects.iter().any(|e| matches!(e, Effect::Record(_))));
    assert!(thread.busy());
    // If that fails, the next save has to bring it.
    thread.recorded(&catalog, Err("Couldn’t save".into()));
    assert!(thread.save_error().is_some());
    thread.save_if_dirty();
    let effects = thread.take_effects();
    assert!(effects.iter().any(|e| matches!(e, Effect::Save(_))));
    assert!(!thread.busy() && thread.agent().is_none());
    assert!(thread.working_directory().join(".git").exists());
}

#[test]
fn a_clients_prompt_keeps_its_id_when_it_crosses_a_turn_of_the_agents_own() {
    let crossed = include_str!("../../../fixtures/claude-code/background-prompt.jsonl");
    let host = Host::new(&replay(crossed, &[]));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    let first = send(&host, "a", &thread, "Run the build in the background.");
    assert_eq!(verdict(first), Ok(Accepted::Started));
    client.until(|c| c.finished() && c.status.state == State::Done);
    let second = send(&host, "b", &thread, "Say hello.");
    assert_eq!(verdict(second), Ok(Accepted::Started));
    client.until(|c| c.turns.len() == 3 && c.finished());
    let ids: Vec<_> = client
        .turns
        .iter()
        .map(|t| t.prompt_id.as_deref())
        .collect();
    assert_eq!(ids, [Some("a"), None, Some("b")]);
    assert_eq!(client.turns[1].prompt, None);
    assert_eq!(client.turns[2].prompt.as_deref(), Some("Say hello."));
}

#[test]
fn an_agent_with_the_old_permissions_ends_with_the_last_thing_it_left_running() {
    let build = include_str!("../../../fixtures/claude-code/background-command.jsonl");
    let ends = [(r#""status":"completed""#, "release")];
    let host = Host::new(&replay(build, &ends));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    verdict(send(
        &host,
        "a",
        &thread,
        "Run the build in the background.",
    ))
    .unwrap();
    client.until(|c| c.finished() && c.status.state == State::Background);
    let fork = thread.read(|t| t.fork_after(0, &[])).unwrap();
    let new = make_branch(&host, fork);
    assert!(new.session.background().is_empty());
    assert!(!thread.record().session.background().is_empty());
    let agent = thread.agent();
    let auto = Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    thread.desk(auto).unwrap();
    assert_eq!(thread.agent(), agent);
    client.until(|c| c.status.running_permissions == Some(Permissions::Manual));
    host.release("release");
    client.until(|c| c.status.running_permissions.is_none());
    assert_eq!(thread.agent(), None);
}

/// A thread of the engine can be at work a moment longer than the window, and must not
/// wake it any more.
#[test]
fn an_engine_that_shut_down_says_nothing_to_its_window() {
    let host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    let (feed, wake) = (host.engine.feed(), thread.wake());
    submit(&thread, "What is a git worktree?");
    replied(&thread, 1);
    assert!(!feed.is_closed() && !wake.is_closed());
    host.engine.shutdown();
    assert!(feed.is_closed() && wake.is_closed());
}

/// How often the agent has run in the folder of a thread.
fn runs(thread: &ThreadHandle) -> usize {
    let folder = thread.read(|t| t.working_directory());
    let notes = fs::read_to_string(folder.join("notes")).unwrap();
    notes.lines().count()
}

/// Makes a thread that goes on from there, and reads it as the desktop does.
fn go_back(host: &Host, from: &ThreadHandle, turn: usize) -> Record {
    let branch = from
        .read(|t| t.branch_off(turn, &["Second".into()]))
        .unwrap();
    make_branch(host, branch)
}

fn make_branch(host: &Host, branch: Branch) -> Record {
    branch.make(&host.engine, &Stop::default()).unwrap()
}

#[test]
fn ordinary_forks_share_the_live_topic_and_respect_leaving() {
    use globe_core::thread_group::{GroupIcon, ThreadGroup};

    let host = Host::new(&replay(TEXT, &[]));
    let mut record = Record::new(host.project());
    record.title = "Check the login".into();
    record
        .session
        .import_exchange("First".into(), "Done".into());
    let mut original = ThreadGroup::from_title("Review");
    original.icon = Some(GroupIcon::Emoji {
        emoji: "🌱".into()
    });
    record.group = Some(original.clone());
    let parent = host.engine.adopt(record, Model::default());
    let fork = || parent.read(|t| t.fork_after(0, &[])).unwrap();
    let set_topic = |group| {
        parent
            .desk(Action::SetGroup {
                expected: parent.record().group,
                group,
            })
            .unwrap();
    };
    host.engine.set_thread_groups_enabled(true);
    let owner = host.engine.test_owner();
    owner.set_thread_groups_enabled(false);
    assert_eq!(make_branch(&host, fork()).group, None);
    assert_eq!(parent.record().group.as_ref(), Some(&original));

    owner.set_thread_groups_enabled(true);
    let first = make_branch(&host, fork());
    assert_eq!(first.group.as_ref(), Some(&original));
    let pending = fork();
    set_topic(None);
    assert_eq!(make_branch(&host, pending).group, None);
    assert_eq!(parent.record().group, None);

    let stopped = Stop::default();
    stopped.now();
    assert!(fork().make(&host.engine, &stopped).is_err());
    assert_eq!(parent.record().group, None);

    let pending = fork();
    set_topic(Some(original.clone()));
    set_topic(None);
    assert_eq!(make_branch(&host, pending).group, None);
    assert_eq!(parent.record().group, None);

    let next = make_branch(&host, fork());
    let fresh = next.group.unwrap();
    assert_ne!(fresh.id, original.id);
    assert_eq!(fresh.name, "Check the login");
    assert_eq!(parent.record().group.as_ref(), Some(&fresh));
    let saved = host.saved();
    let topic = |id: &str| saved.iter().find(|r| r.id == id).unwrap().group.clone();
    assert_eq!(topic(&first.id), Some(original));
    assert_eq!(topic(parent.id()), Some(fresh.clone()));
    assert_eq!(topic(&next.id), Some(fresh));
}

#[test]
fn a_fork_gets_the_files_after_the_reply_before_any_later_edits() {
    let host = in_git("echo x >> notes");
    let old = host.thread();
    submit(&old, "First");
    until(&old, |t| t.state() == State::Done);
    let folder = old.read(Thread::working_directory);
    fs::write(folder.join("notes"), "x\nbetween\n").unwrap();
    say(&old, "Second");
    let before = old.record();
    assert_eq!(old.read(Thread::last_completed_reply), Some(1));
    assert_eq!(old.read(|t| t.can_fork_after(0)), Ok(()));
    let fork = old.read(|t| t.fork_after(0, &["First".into()])).unwrap();
    let record = make_branch(&host, fork);
    assert_eq!(record.title, "First (2)");
    assert_eq!(record.session.turns(), &before.session.turns()[..1]);
    assert_eq!(record.sources.len(), 1);
    assert!(record.sources[&0].session.is_none());
    let resume = record.resume(&Model::default()).unwrap();
    assert!(resume.moved && resume.from.is_some());
    assert_eq!(resume.from, before.sources[&0].reached);
    let parent = record.parent().unwrap();
    assert_eq!((parent.thread.as_str(), parent.turn), (old.id(), 1));
    let new = host.engine.adopt(record, Model::default());
    assert_ne!(branch(&new), branch(&old));
    assert_eq!((runs(&new), runs(&old)), (1, 3));
    assert_eq!(new.read(Thread::last_kept), before.sources[&0].after);
    assert_eq!(old.record().session.turns(), before.session.turns());
    let next = new.read(|t| t.fork_after(0, &[])).unwrap();
    let next = make_branch(&host, next);
    assert_eq!(next.family(), old.id());
    assert_eq!(next.parent().unwrap().thread, new.id());
    assert_eq!(next.resume(&Model::default()), Some(resume));
}

#[test]
fn a_follow_up_that_never_reaches_the_agent_cannot_replace_a_replys_files() {
    let host = in_git("echo x >> notes");
    let thread = host.thread();
    say(&thread, "First");
    until(&thread, |t| t.agent().is_none());
    let notes = thread.read(Thread::working_directory).join("notes");
    fs::write(&notes, "later edit\n").unwrap();
    let unsent = Message {
        text: "Read this".into(),
        pictures: vec![session::Picture {
            document: None,
            file: "missing.png".into(),
            width: 1,
            height: 1,
        }],
    };
    thread.desk(Action::Submit(unsent)).unwrap();
    until(&thread, |t| {
        t.state() == State::Error && t.agent().is_none() && t.can_fork_after(0) != Err(No::Saving)
    });
    assert_eq!(thread.record().turn_count(), 1);
    let fork = thread.read(|t| t.fork_after(0, &[])).unwrap();
    let new = host
        .engine
        .adopt(make_branch(&host, fork), Model::default());
    let copy = new.read(Thread::working_directory).join("notes");
    assert_eq!(fs::read_to_string(copy).unwrap(), "x\n");
    assert_eq!(fs::read_to_string(notes).unwrap(), "later edit\n");
}

#[test]
fn a_local_fork_leaves_the_running_reply_its_grant_queue_and_draft() {
    let host = Host::new(&offering());
    let mut record = Record::new_in_workspace(host.project(), WorkspaceChoice::Project);
    let picture = session::Picture {
        document: None,
        file: "first.png".into(),
        width: 1,
        height: 1,
    };
    let doc = session::Picture::document(
        "f34cc6be-f3bd-4fe9-8b54-82cdd24676f0",
        "report.csv".into(),
        3,
    )
    .unwrap();
    record.session.apply(Event::Attached {
        pictures: vec![picture.clone(), doc.clone()],
    });
    record
        .session
        .import_exchange("First".into(), "Done".into());
    let old = host.engine.adopt(record, Model::default());
    old.save_picture(&picture.file, b"picture".to_vec())
        .unwrap();
    old.save_document(&doc, b"x,5").unwrap();
    let mut client = Client::new(&old);
    submit(&old, "Second");
    grant(&old, &mut client);
    old.desk(Action::Enqueue("leave".into())).unwrap();
    old.desk(Action::KeepDraft("Later".into())).unwrap();
    assert_eq!(old.read(Thread::last_completed_reply), Some(0));
    assert_eq!(old.read(|t| t.can_fork_after(1)), Err(No::NotHere));
    let fork = old.read(|t| t.fork_after(0, &[])).unwrap();
    let record = make_branch(&host, fork);
    assert_eq!(record.session.turns(), &old.record().session.turns()[..1]);
    assert!(record.draft.is_empty() && record.draft_pictures.is_empty());
    assert!(record.worktree().is_none());
    let new = host.engine.adopt(record, Model::default());
    assert_eq!(new.read(Thread::workspace_choice), WorkspaceChoice::Project);
    assert_eq!(new.read(Thread::working_directory), host.project());
    let folder = new.read(Thread::pictures_folder).unwrap();
    assert_ne!(folder, old.read(Thread::pictures_folder).unwrap());
    assert_eq!(fs::read(folder.join(picture.file)).unwrap(), b"picture");
    fs::remove_file(
        doc.path(&old.read(Thread::pictures_folder).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(doc.document_bytes(&folder).unwrap(), b"x,5");
    assert!(new.agent().is_none() && !holds_a_grant(&new));
    assert!(new.queue().is_empty());
    assert!(old.record().session.turn_open() && holds_a_grant(&old));
    assert_eq!(waiting(&old).0, ["leave"]);
    assert_eq!(old.record().draft, "Later");
    host.release("release");
    replied(&old, 3);
}

#[test]
fn a_fork_never_resumes_a_codex_or_acp_session_or_inherits_bypass() {
    let host = Host::new(&replay(TEXT, &[]));
    for provider in [Provider::Codex, Provider::Acp] {
        let model = Model {
            provider,
            backend: (provider == Provider::Acp).then(|| uuid::Uuid::new_v4().to_string()),
            ..Model::default()
        };
        let mut record = Record::new(host.project());
        record.model = Some(model.clone());
        record.permissions = Permissions::Bypass;
        record
            .session
            .import_exchange("First".into(), "Done".into());
        record.sources.insert(
            0,
            Source {
                model: model.clone(),
                session: Some(session::SessionId::new("parent")),
                reached: Some("answer".into()),
                ..Source::default()
            },
        );
        let old = Thread::new(record, host.engine.archive(), Model::default());
        let new = make_branch(&host, old.fork_after(0, &[]).unwrap());
        assert_eq!(new.permissions, Permissions::Manual);
        assert_eq!(new.resume(&model), None);
        assert!(old.record().resume(&model).is_some());
    }
}

#[test]
fn a_fork_requires_a_completed_answer_with_text() {
    let host = Host::new(&replay(TEXT, &[]));
    let mut record = Record::new(host.project());
    record
        .session
        .import_exchange("First".into(), "Done".into());
    record.session.import_exchange("Silent".into(), "  ".into());
    record.session.import_turn(
        "Tool".into(),
        [session::ImportedItem::Tool {
            name: "Read".into(),
            input: serde_json::json!({}),
            result: None,
        }],
        Outcome::Completed,
    );
    for outcome in [
        Outcome::Interrupted,
        Outcome::Failed { errors: vec![] },
        Outcome::Abandoned,
    ] {
        let text = session::ImportedItem::Text("Partial".into());
        record.session.import_turn("Again".into(), [text], outcome);
    }
    let old = Thread::new(record, host.engine.archive(), Model::default());
    assert_eq!(old.last_completed_reply(), Some(0));
    for turn in (1..=old.record().turn_count()).chain([usize::MAX]) {
        assert_eq!(old.can_fork_after(turn), Err(No::NotHere));
        assert!(old.fork_after(turn, &[]).is_none());
    }
}

/// The CLI is asked to go on from there in a session of its own, once.
#[test]
fn a_new_thread_goes_on_from_an_earlier_prompt_and_the_old_one_stays() {
    let mut host = in_git("echo x >> notes; { printf '%s ' \"$@\"; echo; } >> ../launches");
    let old = host.thread();
    for (i, prompt) in ["First", "Second", "Third"].into_iter().enumerate() {
        submit(&old, prompt);
        replied(&old, i + 1);
        // This recording answers once. The next prompt needs a fresh process.
        until(&old, |t| t.agent().is_none());
    }
    let (id, session) = (old.id().to_owned(), old.record().session);
    drop(old);
    host.restart();
    let old = host.engine.thread(&id).unwrap();
    // Nothing of it has been read yet.
    assert_eq!(old.read(|t| t.can_branch_off(1)), Err(No::NotHere));
    old.opened().recv_blocking().unwrap_err();
    let from = old.record();
    let launches = from.worktree().map(|_| {
        let folder = old.read(|t| t.working_directory());
        folder.with_file_name("launches")
    });
    let launches = || fs::read_to_string(launches.as_ref().unwrap()).unwrap();

    let record = go_back(&host, &old, 1);
    assert_eq!((&*record.title, &*record.draft), ("Second (2)", "Second"));
    assert_eq!(record.session.turns(), &session.turns()[..1]);
    // An earlier build would go on in it, and the old thread with it.
    assert!(record.sources[&0].session.is_none());
    let new = host.engine.adopt(record, Model::default());
    assert_ne!(branch(&new), branch(&old));
    assert_eq!((runs(&new), runs(&old)), (1, 3));
    let parent = new.record().parent().cloned().unwrap();
    assert_eq!((&*parent.thread, parent.turn), (old.id(), 1));
    assert!(new.record().only_inherited());
    submit(&new, "Something else");
    replied(&new, 2);
    until(&new, |t| t.agent().is_none());
    assert!(!new.record().only_inherited());
    // Its history names files in the other copy.
    let told = |thread: &ThreadHandle| {
        let folder = thread.read(|t| t.working_directory());
        let lines = fs::read_to_string(folder.join("received")).unwrap();
        lines.contains("began in another copy") && lines.contains(folder.to_str().unwrap())
    };
    assert!(told(&new) && !told(&old));
    // The recorded session, and the only message in it.
    let id = |n: u32| format!("00000000-0000-4000-8000-{n:012}");
    let resumed = format!("--resume {}", id(1));
    let forked = format!("{resumed} --fork-session --resume-session-at {}", id(31));
    let said = launches();
    assert!(said.lines().last().unwrap().contains(&forked), "{said}");
    // From here on it is like any other.
    submit(&new, "More");
    replied(&new, 3);
    let said = launches();
    let last = said.lines().last().unwrap();
    assert!(
        last.contains(&resumed) && !last.contains("--fork"),
        "{last}"
    );
    assert_eq!((runs(&new), runs(&old)), (3, 3));
    assert_eq!(old.record().session.turns(), session.turns());

    // Its first own prompt was sent into the session of the old thread too.
    let third = host.engine.adopt(go_back(&host, &new, 1), Model::default());
    assert_eq!(third.record().family(), old.id());
    let others = host.engine.other_tries(old.id()).into_iter();
    let mut others: Vec<_> = others.map(|other| other.id).collect();
    others.sort();
    let mut tries = [new.id().to_owned(), third.id().to_owned()];
    tries.sort();
    assert_eq!(others, tries);
    submit(&third, "A third way");
    replied(&third, 2);
    let said = launches();
    assert!(said.lines().last().unwrap().contains(&forked), "{said}");

    // A prompt that came along has its files where the old thread kept them.
    let long = host.engine.adopt(go_back(&host, &old, 2), Model::default());
    assert_eq!(runs(&long), 2);
    let short = host
        .engine
        .adopt(go_back(&host, &long, 1), Model::default());
    assert_eq!((runs(&short), runs(&long), runs(&old)), (1, 2, 3));
}

/// Nothing ran in it yet, so it has nothing to say about that.
#[test]
fn a_new_thread_does_not_say_how_the_other_one_ended() {
    let host = Host::new(&limited());
    let old = host.thread();
    submit(&old, "What is a git worktree?");
    // The recorded CLI ends after that, and must not get the next prompt.
    until(&old, |t| t.state() == State::Failed && t.agent().is_none());
    submit(&old, "Try once more");
    replied(&old, 2);
    let new = host.engine.adopt(go_back(&host, &old, 1), Model::default());
    assert_eq!(new.state(), State::Done);
    assert!(new.read(|t| t.summary().note.is_none() && t.summary().unsent));
}

/// The project went on meanwhile, and maybe has the work of the first try.
#[test]
fn a_new_thread_from_the_first_prompt_begins_where_the_old_one_did() {
    let host = in_git("echo x >> notes");
    let old = host.thread();
    submit(&old, "First");
    replied(&old, 1);
    git(&host.project(), &["merge", "-q", &branch(&old)]);
    fs::write(host.project().join("later"), "").unwrap();
    git(&host.project(), &["add", "later"]);
    git(&host.project(), &["commit", "-qm", "Later"]);
    let record = go_back(&host, &old, 0);
    assert!(record.unsent());
    assert_eq!(record.heading(), "First");
    let new = host.engine.adopt(record, Model::default());
    let folder = new.read(|t| t.working_directory());
    assert!(!folder.join("notes").exists() && !folder.join("later").exists());
    submit(&new, "First, but better");
    replied(&new, 1);
    assert_eq!(runs(&new), 1);
}

/// Someone stops a reply, says what was wrong, and wants to say it in another way.
#[test]
fn a_new_thread_after_a_stopped_reply_goes_on_from_the_one_before() {
    let host = in_git("echo x >> notes");
    let old = host.thread();
    for (i, prompt) in ["First", "Second", "Third"].into_iter().enumerate() {
        submit(&old, prompt);
        replied(&old, i + 1);
    }
    let whole = go_back(&host, &old, 2);
    assert!(!whole.forgets());
    // As if the second had been stopped before it said anything whole.
    old.desk_with(|thread| {
        let record = thread.record_mut();
        record.sources.get_mut(&1).unwrap().reached = None;
        let mut session = serde_json::to_value(&record.session).unwrap();
        session["turns"][1]["state"] = serde_json::json!({ "Finished": "Interrupted" });
        record.session = serde_json::from_value(session).unwrap();
    });
    let record = go_back(&host, &old, 2);
    assert!(record.forgets());
    let model = Model::default();
    let resume = record.resume(&model).unwrap();
    assert_eq!(resume, whole.resume(&model).unwrap());
    // It can be told what it doesn't know.
    let new = host.engine.adopt(record, model);
    assert!(!new.read(Thread::shares_history));
    assert!(
        new.read(|t| t.handoff())
            .unwrap()
            .contains("Request: Second")
    );
    submit(&new, "Third, but better");
    replied(&new, 3);
    let received =
        fs::read_to_string(new.read(Thread::working_directory).join("received")).unwrap();
    let last = received.lines().last().unwrap();
    assert!(
        matches!(
            globe_core::claude::parse_host_line(last).map(|line| line.command),
            Some(session::Command::Prompt(text)) if text.ends_with("Third, but better")
        ),
        "{last}"
    );
    assert!(!new.record().forgets());
    assert_eq!(new.read(|t| t.handoff()), None);
    // With nothing whole before it, it starts fresh.
    let record = go_back(&host, &old, 1);
    old.desk_with(|thread| thread.record_mut().sources.get_mut(&0).unwrap().reached = None);
    assert!(record.resume(&Model::default()).is_some());
    let record = go_back(&host, &old, 1);
    assert_eq!(record.resume(&Model::default()), None);
}

/// Every copy and every branch that Git knows of.
fn trees(host: &Host) -> String {
    let said = ["worktree list", "branch --all"].map(|args| {
        let mut git = Command::new("git");
        git.args(args.split(' ')).current_dir(host.project());
        String::from_utf8(git.output().unwrap().stdout).unwrap()
    });
    said.concat()
}

/// Its folder is there, and maybe half of the files. No thread knows of it.
#[test]
fn a_copy_that_a_crash_left_half_made_is_removed_at_the_next_start() {
    let mut host = in_git("echo x >> notes");
    let old = host.thread();
    submit(&old, "First");
    replied(&old, 1);
    submit(&old, "Second");
    replied(&old, 2);
    let before = trees(&host);
    let id = "00000000-0000-4000-8000-000000000009";
    let root = host
        .dir
        .path()
        .canonicalize()
        .unwrap()
        .join("support/worktrees")
        .join(id);
    let kept = serde_json::to_value(&old.record().sources[&1].kept).unwrap();
    let head = kept["head"].as_str().unwrap();
    let add = ["worktree", "add", "-q", "--no-checkout", "-b", "globe/half"];
    git(
        &host.project(),
        &[&add[..], &[root.to_str().unwrap(), head]].concat(),
    );
    let note = serde_json::json!({ "project": host.project(), "root": root,
        "branch": "globe/half", "kept": kept });
    let making = host.dir.path().join("support/making");
    fs::create_dir_all(&making).unwrap();
    // One that is still being made, by a process that runs.
    let other = making.join("00000000-0000-4000-8000-000000000008.json");
    fs::write(&other, "{}").unwrap();
    let running = fs::File::open(&other).unwrap();
    running.lock().unwrap();
    fs::write(making.join(format!("{id}.json")), note.to_string()).unwrap();
    assert_ne!(trees(&host), before);
    host.restart();
    let deadline = Instant::now() + Duration::from_secs(20);
    while making.join(format!("{id}.json")).exists() {
        assert!(Instant::now() < deadline, "the note is still there");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(trees(&host), before);
    assert!(!root.exists() && other.exists());
}

#[test]
fn a_new_thread_that_is_not_made_leaves_nothing_behind() {
    let host = in_git("echo x >> notes");
    let old = host.thread();
    submit(&old, "First");
    replied(&old, 1);
    submit(&old, "Second");
    replied(&old, 2);
    let before = trees(&host);
    let make = |stop: &Stop| {
        let branch = old.read(|t| t.branch_off(1, &[])).unwrap();
        branch.make(&host.engine, stop).unwrap_err()
    };
    let stop = Stop::default();
    stop.now();
    make(&stop);
    assert_eq!(trees(&host), before);
    // The copy is made, and then the thread can't be saved.
    old.drain_saves();
    let threads = host.dir.path().join("support/threads/v2");
    let project = fs::read_dir(&threads).unwrap().next().unwrap().unwrap();
    let away = host.dir.path().join("away");
    fs::rename(project.path(), &away).unwrap();
    fs::write(project.path(), "in the way").unwrap();
    make(&Stop::default());
    assert_eq!(trees(&host), before);
    fs::remove_file(project.path()).unwrap();
    fs::rename(&away, project.path()).unwrap();
}

/// The files of the time are gone, so the conversation would talk about others.
#[test]
fn no_thread_begins_where_the_files_of_the_copy_were_not_kept() {
    let host = in_git("echo x >> notes");
    let thread = host.thread();
    say(&thread, "First");
    say(&thread, "Second");
    let detached = Thread::new(thread.record(), None, Model::default());
    assert_eq!(detached.can_fork_after(0), Err(No::NotHere));
    assert!(detached.fork_after(0, &[]).is_none());
    thread.desk_with(|t| t.record_mut().sources.get_mut(&0).unwrap().after = None);
    assert_eq!(
        thread.read(|t| t.can_fork_after(0)),
        Err(No::NothingKept(None))
    );
    assert!(thread.read(|t| t.fork_after(0, &[])).is_none());
    assert_eq!(thread.read(|t| t.can_branch_off(1)), Ok(()));
    assert_eq!(thread.read(|t| t.can_branch_off(2)), Err(No::NotHere));
    thread.desk_with(|t| t.record_mut().sources.get_mut(&1).unwrap().kept = None);
    assert_eq!(thread.read(|t| t.can_fork_after(1)), Ok(()));
    assert_eq!(
        thread.read(|t| t.can_branch_off(1)),
        Err(No::NothingKept(None))
    );
    assert!(thread.read(|t| t.branch_off(1, &[])).is_none());
    thread.desk_with(|t| t.record_mut().sources.get_mut(&1).unwrap().after = None);
    assert_eq!(thread.read(Thread::last_completed_reply), Some(1));
    assert!(thread.read(|t| t.fork_after(1, &[])).is_none());
}

/// Has the limit stop a prompt, and chooses to go on this much later.
fn stopped(host: &Host, wait: Duration) -> ThreadHandle {
    let thread = host.thread();
    submit(&thread, "What is a git worktree?");
    until(&thread, |t| t.state() == State::Failed);
    let at_ms = millis(SystemTime::now() + wait);
    thread.desk(Action::GoOnAt { at_ms, again: true }).unwrap();
    assert_eq!(thread.read(|t| t.goes_on_ms()), Some(at_ms));
    assert!(thread.read(|t| t.queue().paused() && t.tries_again()));
    assert!(host.engine.goes_on_ms().is_some());
    // The row says when it goes on, and not that there is something to read.
    assert!(!thread.read(|t| t.summary().unread));
    thread
}

/// The messages that wait, and whether the thread is about to go on.
fn waiting(thread: &ThreadHandle) -> (Vec<String>, bool) {
    thread.read(|t| {
        let texts = t.queue().prompts().map(|(_, message)| message.text.clone());
        (texts.collect(), t.goes_on_ms().is_some() || t.busy())
    })
}

#[test]
fn a_prompt_that_a_limit_stopped_goes_out_again_at_the_time_the_user_chose() {
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_millis(400));
    // A window that was left open on Changes holds prompts back.
    thread.desk(Action::Hold(true)).unwrap();
    // Not one moment before.
    let at = thread.read(|t| t.goes_on_ms()).unwrap();
    until(&thread, |t| t.goes_on_ms().is_none());
    assert!(millis(SystemTime::now()) >= at);
    until(&thread, |t| !t.busy() && t.queue().is_empty());
    assert_eq!(thread.state(), State::Done);
    let prompts = thread.read(|t| {
        let turns = t.record().session.turns().iter();
        turns.map(|turn| turn.prompt.clone()).collect::<Vec<_>>()
    });
    assert_eq!(prompts, vec![Some("What is a git worktree?".to_owned()); 2]);
    assert!(host.engine.goes_on_ms().is_none());
    // It is still for the user to go on.
    submit_held(&thread);
}

/// The failed prompt is only on disk until somebody opens the thread.
#[test]
fn a_saved_thread_that_a_limit_stopped_can_be_told_to_go_on() {
    let mut host = Host::new(&limited());
    let thread = host.thread();
    submit(&thread, "What is a git worktree?");
    submit(&thread, "And then?");
    until(&thread, |t| t.state() == State::Failed);
    assert_eq!(waiting(&thread).0, ["And then?"]);
    let id = thread.id().to_owned();
    drop(thread);
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    assert!(thread.read(|t| !t.record().opened()));
    let at_ms = millis(SystemTime::now() + Duration::from_secs(60));
    thread.desk(Action::GoOnAt { at_ms, again: true }).unwrap();
    until(&thread, |t| t.goes_on_ms() == Some(at_ms));
    let both = ["What is a git worktree?", "And then?"].map(str::to_owned);
    assert_eq!(waiting(&thread), (both.to_vec(), true));
    assert!(host.engine.goes_on_ms().is_some());
}

/// Whoever thinks of one more thing before bed writes it down here.
#[test]
fn a_message_to_a_waiting_thread_waits_with_the_others() {
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_secs(60));
    submit(&thread, "And list the dead imports");
    let all = ["What is a git worktree?", "And list the dead imports"].map(str::to_owned);
    assert_eq!(waiting(&thread), (all.to_vec(), true));
    // With other permissions, all of them would need a yes. One click gives it, and the
    // time is there again.
    let at = thread.read(|t| t.goes_on_ms());
    let auto = Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    thread.desk(auto).unwrap();
    assert_eq!(thread.read(|t| t.goes_on_ms()), None);
    let at_ms = at.unwrap();
    let refused = thread.desk(Action::GoOnAt {
        at_ms,
        again: false,
    });
    assert_eq!(refused, Err(Refusal::SettingsChanged));
    // Back to what they were written for, nothing stands in their way.
    let manual = Action::ChangePermissionsAtTheComputer(Permissions::Manual);
    thread.desk(manual).unwrap();
    assert_eq!(thread.read(|t| t.goes_on_ms()), at);
    let auto = Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    thread.desk(auto).unwrap();
    thread.desk(Action::UseSelection).unwrap();
    assert_eq!(thread.read(|t| t.goes_on_ms()), at);
    assert_eq!(waiting(&thread), (all.to_vec(), true));
    // Settling takes it away, and so does Undo bring it back.
    thread.desk(Action::ToggleSettled).unwrap();
    assert_eq!(thread.read(|t| t.goes_on_ms()), None);
    thread.desk(Action::ToggleSettled).unwrap();
    assert_eq!(thread.read(|t| t.goes_on_ms()), at);
    // But not after the user said no.
    thread.desk(Action::Stay).unwrap();
    thread.desk(Action::ToggleSettled).unwrap();
    thread.desk(Action::ToggleSettled).unwrap();
    assert_eq!(thread.read(|t| t.goes_on_ms()), None);
}

/// Whoever stops or takes out what waits is done with that time.
#[test]
fn a_time_that_was_given_up_does_not_come_back_with_other_messages() {
    let auto = || Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    for give_up in [Action::Stop, Action::RemoveQueued(0)] {
        let host = Host::new(&limited());
        let thread = stopped(&host, Duration::from_secs(60));
        thread.desk(auto()).unwrap();
        let _ = thread.desk(give_up.clone());
        thread.desk(Action::UseSelection).unwrap();
        assert_eq!(thread.read(|t| t.goes_on_ms()), None, "{give_up:?}");
        host.engine.shutdown();
    }
}

/// They changed their mind, and think of one more thing.
#[test]
fn a_message_waits_as_long_as_the_limit_does_whatever_else_was_decided() {
    let auto = || Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    for decided in [Action::Stay, auto()] {
        let host = Host::new(&limited());
        let thread = stopped(&host, Duration::from_secs(60));
        thread.desk(decided).unwrap();
        submit(&thread, "And one more thing");
        let all = ["What is a git worktree?", "And one more thing"].map(str::to_owned);
        assert_eq!(waiting(&thread), (all.to_vec(), false));
        assert_eq!(thread.record().session.turns().len(), 1);
        host.engine.shutdown();
    }
}

/// Such as after a restart, when nobody knows of the limit any more.
#[test]
fn a_second_message_that_a_limit_stopped_waits_behind_the_first() {
    let mut host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_millis(100));
    let id = thread.id().to_owned();
    drop(thread);
    host.engine.shutdown();
    std::thread::sleep(Duration::from_millis(150));
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    thread.opened().recv_blocking().unwrap_err();
    assert!(thread.read(Thread::tries_again));
    let sent = host.received();
    thread.desk_with(|t| {
        // The same limit stops the next one too.
        let events = [
            Event::Sent(session::Command::Prompt("And then?".into())),
            Event::TurnFinished {
                outcome: Outcome::Failed { errors: Vec::new() },
            },
        ];
        t.receive(&Catalog::loading(), events.into_iter().map(Update::Event));
    });
    assert_eq!(host.received(), sent);
    assert!(!thread.read(Thread::tries_again), "that one is new");
    let at_ms = millis(SystemTime::now() + Duration::from_secs(60));
    thread.desk(Action::GoOnAt { at_ms, again: true }).unwrap();
    let both = ["What is a git worktree?", "And then?"].map(str::to_owned);
    assert_eq!(waiting(&thread), (both.to_vec(), true));
    assert!(thread.read(Thread::tries_again));
}

/// The prompt was written for an agent without the user's own skills. Nobody touches the
/// thread itself.
#[test]
fn another_setup_takes_the_time_at_once_and_a_no_stays_a_no() {
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_secs(60));
    let choose = |own: Own| {
        let mut catalog = host.engine.models();
        catalog.set_own(own);
        host.engine.set_models(catalog);
        thread.read(|t| t.goes_on_ms().is_some())
    };
    assert!(!choose(Own::Skills));
    assert!(choose(Own::Nothing));
    // Also for a time that a change had taken away already.
    assert!(!choose(Own::Skills));
    thread.desk(Action::Stay).unwrap();
    assert!(!choose(Own::Nothing));
}

/// Such as from the button in the sidebar for all of them.
#[test]
fn a_time_that_is_refused_leaves_the_queue_as_it_was() {
    let host = Host::new(&limited());
    let thread = host.thread();
    submit(&thread, "What is a git worktree?");
    submit(&thread, "And then?");
    until(&thread, |t| t.state() == State::Failed);
    let auto = Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    thread.desk(auto).unwrap();
    let at_ms = millis(SystemTime::now() + Duration::from_secs(60));
    let refused = thread.desk(Action::GoOnAt { at_ms, again: true });
    assert_eq!(refused, Err(Refusal::SettingsChanged));
    assert_eq!(waiting(&thread), (vec!["And then?".into()], false));
    assert!(!thread.read(Thread::tries_again));
}

/// The window was left with a message open for changes.
#[test]
fn an_edit_left_open_does_not_hold_a_thread_back() {
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_millis(400));
    let number = thread.read(|t| t.queue().previews().next().unwrap().0);
    thread.desk(Action::HoldQueued(Some(number))).unwrap();
    until(&thread, |t| t.goes_on_ms().is_none());
    until(&thread, |t| !t.busy() && t.queue().is_empty());
    assert_eq!(thread.state(), State::Done);

    // A later message still waits for the end of its edit.
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_secs(1));
    submit(&thread, "Not like this");
    let number = thread.read(|t| t.queue().previews().last().unwrap().0);
    thread.desk(Action::HoldQueued(Some(number))).unwrap();
    until(&thread, |t| t.goes_on_ms().is_none());
    until(&thread, |t| !t.busy() && t.state() == State::Done);
    assert_eq!(waiting(&thread).0, ["Not like this"]);
}

fn submit_held(thread: &ThreadHandle) {
    let held = thread.desk(Action::Submit("Another".into()));
    assert_eq!(held, Err(Refusal::Held));
}

/// The user agreed to a time. An update of Globe before it changes nothing, and once
/// it has passed, opening Globe must not start an agent.
#[test]
fn a_restart_keeps_the_time_to_go_on_until_it_has_passed() {
    let mut host = Host::new(&limited());
    let id = stopped(&host, Duration::from_secs(3)).id().to_owned();
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    assert!(host.engine.goes_on_ms().is_some());
    until(&thread, |t| t.goes_on_ms().is_none() && !t.busy());
    until(&thread, |t| t.state() == State::Done);
    drop(thread);

    let mut host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_millis(300));
    let (id, before) = (
        thread.id().to_owned(),
        thread.read(|t| t.summary().into_owned()),
    );
    drop(thread);
    host.engine.shutdown();
    let sent = host.received();
    std::thread::sleep(Duration::from_millis(400));
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    assert!(!waiting(&thread).1);
    assert_eq!(waiting(&thread).0.len(), 1);
    // The user counted on it.
    assert!(thread.read(|t| t.summary().unread && t.state() == State::Error));
    let alert = thread.read(|t| t.summary().alert(&before));
    assert_eq!(alert, Some(Alert::Failed));
    assert!(host.engine.goes_on_ms().is_none());
    assert_eq!(host.received(), sent);
    // The message is about that once.
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    assert_eq!(thread.read(|t| t.error().map(str::to_owned)), None);
    thread.opened().recv_blocking().unwrap_err();
    thread.desk(Action::ResumeQueue).unwrap();
    until(&thread, |t| !t.busy() && t.queue().is_empty());
}

/// Whatever the user does about the thread after the click takes the time back.
#[test]
fn a_time_to_go_on_is_over_once_the_user_chooses_otherwise() {
    for change in [
        Action::Stay,
        Action::SetEffort("high".into()),
        Action::ChangePermissionsAtTheComputer(Permissions::Auto),
        Action::ToggleSettled,
        Action::RemoveQueued(0),
        Action::ResumeQueue,
    ] {
        let host = Host::new(&limited());
        let thread = stopped(&host, Duration::from_secs(60));
        thread.desk(change.clone()).unwrap();
        assert_eq!(thread.read(|t| t.goes_on_ms()), None, "{change:?}");
        assert!(host.engine.goes_on_ms().is_none());
        host.engine.shutdown();
    }
    // A choice that is no other one changes nothing.
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_secs(60));
    thread.desk(Action::KeepDraft("And then".into())).unwrap();
    thread
        .desk(Action::RewriteQueued {
            number: 0,
            text: "What is a worktree?".into(),
        })
        .unwrap();
    assert_eq!(waiting(&thread), (vec!["What is a worktree?".into()], true));
    // The first words don't come back beside the new ones.
    thread.desk(Action::Stay).unwrap();
    let at_ms = u64::MAX;
    thread.desk(Action::GoOnAt { at_ms, again: true }).unwrap();
    assert_eq!(waiting(&thread).0, ["What is a worktree?"]);
}

/// The process of an agent can live on after its reply, and end whenever it likes.
#[test]
fn an_agent_that_ends_after_the_click_takes_no_time_back() {
    let script = replay(LIMIT, &[]);
    let host = Host::new(&format!("{script}\n{}\n", globe_testing::until("leave")));
    let thread = stopped(&host, Duration::from_secs(60));
    assert!(thread.read(|t| t.agent().is_some()));
    host.release("leave");
    until(&thread, |t| t.agent().is_none());
    assert_eq!(
        waiting(&thread),
        (vec!["What is a git worktree?".into()], true)
    );
}

/// The button beside the queue sends the queue, and the one beside **Try again** the
/// last prompt too.
#[test]
fn only_what_the_button_is_beside_goes_on() {
    for again in [false, true] {
        let host = Host::new(&replay(LIMIT, &[RESULT]));
        let thread = host.thread();
        submit(&thread, "First");
        until(&thread, |t| t.can_queue() && t.record().session.turn_open());
        thread.desk(Action::Enqueue("Second".into())).unwrap();
        host.release("release");
        until(&thread, |t| t.state() == State::Failed);
        let at_ms = u64::MAX;
        thread.desk(Action::GoOnAt { at_ms, again }).unwrap();
        let expected: &[&str] = if again {
            &["First", "Second"]
        } else {
            &["Second"]
        };
        assert_eq!(waiting(&thread).0, expected);
        // Nothing waits in a thread whose reply ended well.
        host.engine.shutdown();
    }
    let host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    submit(&thread, "What is a git worktree?");
    replied(&thread, 1);
    let at_ms = u64::MAX;
    let refused = thread.desk(Action::GoOnAt { at_ms, again: true });
    assert_eq!(refused, Err(Refusal::NothingQueued));
}

/// The user merged it on GitHub, and then went on in the thread.
#[test]
fn a_merged_pull_request_says_nothing_about_newer_work() {
    let host = in_git("echo x >> notes");
    let thread = host.thread();
    submit(&thread, "Take a note");
    replied(&thread, 1);
    until(&thread, |t| t.outside() > 0);
    let copy = thread.read(|t| t.working_directory());
    git(&copy, &["add", "."]);
    git(&copy, &["commit", "-m", "Notes"]);
    let pull = |stage| {
        Action::NotePull(Some(PullRequest {
            number: 7,
            stage,
            checks: Checks::Passed,
            head: {
                let head = ["rev-parse", "HEAD"];
                let output = Command::new("git").current_dir(&copy).args(head).output();
                String::from_utf8(output.unwrap().stdout)
                    .unwrap()
                    .trim()
                    .into()
            },
        }))
    };
    let says = |t: &Thread| {
        let summary = t.summary();
        let stage = summary.pull.as_ref().map(|pull| pull.stage);
        (stage, summary.beyond, summary.to_review())
    };
    thread.desk(pull(Stage::Merged)).unwrap();
    until(&thread, |t| says(t) == (Some(Stage::Merged), false, false));
    thread.desk(Action::MarkRead).unwrap();
    assert!(thread.read(|t| t.would_settle(u64::MAX, false)));

    submit(&thread, "Another one");
    replied(&thread, 2);
    until(&thread, |t| says(t) == (None, true, true));
    thread.desk(Action::MarkRead).unwrap();
    assert!(!thread.read(|t| t.would_settle(u64::MAX, false)));
    // An open one goes on, and says that there is more.
    thread.desk(Action::NotePull(None)).unwrap();
    thread.desk(pull(Stage::Open)).unwrap();
    until(&thread, |t| says(t) == (Some(Stage::Open), true, true));
    // On another branch, nobody knows of any.
    git(&copy, &["switch", "-c", "elsewhere"]);
    thread.desk(Action::LookForRepository).unwrap();
    until(&thread, |t| says(t).0.is_none());
}

/// The branch can still have the work, and the thread can get its folder back.
#[test]
fn work_still_counts_after_its_folder_is_gone() {
    let host = in_git("echo x >> notes");
    let thread = host.thread();
    submit(&thread, "Take a note");
    replied(&thread, 1);
    until(&thread, |t| t.outside() > 0);
    let files = thread.read(|t| t.outside());
    let copy = thread.read(|t| t.working_directory());
    git(&copy, &["add", "."]);
    git(&copy, &["commit", "-m", "Notes"]);
    fs::remove_dir_all(copy).unwrap();
    thread.desk(Action::LookForRepository).unwrap();
    // Nobody says when the look is over.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(thread.read(|t| t.outside()), files);
    assert!(!thread.read(|t| t.would_settle(u64::MAX, false)));
}

/// No window has to look for that.
#[test]
fn a_thread_whose_work_is_not_in_the_project_says_so_and_is_not_put_away() {
    let mut host = in_git("echo x >> notes");
    let thread = host.thread();
    submit(&thread, "Take a note");
    replied(&thread, 1);
    // The note, and what the stand-in for the agent writes down.
    until(&thread, |t| t.outside() == 2);
    thread.desk(Action::MarkRead).unwrap();
    assert!(!thread.read(|t| t.would_settle(u64::MAX, false)));
    let next = host.thread();
    let left = host.engine.left_outside(&host.project(), next.id());
    assert_eq!(left, [("Take a note".to_owned(), 2)]);
    let id = thread.id().to_owned();
    drop((thread, next));
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    assert_eq!(thread.read(|t| t.summary().outside), 2);
    // Whoever settles it by hand has seen that.
    thread.desk(Action::ToggleSettled).unwrap();
    assert!(host.engine.left_outside(&host.project(), "").is_empty());
    thread.desk(Action::ToggleSettled).unwrap();
    // Work that came in on GitHub is no reason to keep it, although the folder lacks it.
    let pull = |stage| PullRequest {
        number: 7,
        stage,
        checks: Checks::Passed,
        head: "abc".into(),
    };
    for (stage, goes) in [(Stage::Open, false), (Stage::Merged, true)] {
        thread.desk(Action::NotePull(Some(pull(stage)))).unwrap();
        assert_eq!(thread.read(|t| t.would_settle(u64::MAX, false)), goes);
    }
    drop(thread);
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    let said = thread.read(|t| t.summary().pull.map(|pull| pull.into_owned()));
    assert_eq!(said, Some(pull(Stage::Merged)));
    thread.desk(Action::NotePull(None)).unwrap();
    thread.desk(Action::NoteOutside(0)).unwrap();
    assert!(thread.read(|t| t.would_settle(u64::MAX, false)));

    // An older build never counted, so that comes first.
    let settle = Action::SettleIfIdle {
        now_ms: u64::MAX,
        in_use: false,
    };
    drop(thread);
    host.engine.shutdown();
    let mut metas = host
        .transcripts()
        .into_iter()
        .map(|path| path.with_file_name("meta.json"));
    let meta = metas
        .find(|path| path.to_string_lossy().contains(&id))
        .unwrap();
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
    assert_eq!(saved["outside"].take(), 0);
    fs::write(&meta, saved.to_string()).unwrap();
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    assert_eq!(thread.desk(settle.clone()), Ok(Done::No));
    until(&thread, |t| t.outside() == 2);
    assert_eq!(thread.desk(settle.clone()), Ok(Done::No));
    // Globe can bring back what was in a copy that somebody deleted, so that counts too,
    // until the user has seen it and says otherwise.
    let copy = thread.read(|t| t.working_directory());
    fs::rename(&copy, copy.with_extension("gone")).unwrap();
    thread.desk(Action::LookForRepository).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(thread.read(Thread::outside), 2);
    assert_eq!(thread.desk(settle), Ok(Done::No));
    thread.desk(Action::ToggleSettled).unwrap();
}

/// Setup can leave a file in the copy of a thread that nobody writes in.
#[test]
fn an_empty_thread_with_something_in_its_copy_can_be_put_away() {
    let host = in_git("");
    let thread = host.thread();
    assert_eq!(thread.desk(Action::ToggleSettled), Err(Refusal::Unsent));
    let create = Action::CreateWorktree {
        branch: "globe/empty".into(),
        base: None,
    };
    thread.desk(create).unwrap();
    until(&thread, |t| t.record().worktree().is_some() && !t.busy());
    assert_eq!(thread.desk(Action::ToggleSettled), Err(Refusal::Unsent));
    let folder = thread.read(|t| t.working_directory());
    fs::write(folder.join("package-lock.json"), "{}").unwrap();
    thread.desk(Action::LookForRepository).unwrap();
    until(&thread, |t| t.outside() == 1);
    thread.desk(Action::ToggleSettled).unwrap();
    assert!(thread.read(|t| t.settled()));
}

/// The limit is one of Claude's, and the user goes on with another provider meanwhile.
#[test]
fn a_limit_holds_back_only_what_goes_to_its_own_model() {
    for no in [false, true] {
        let host = Host::new(&limited());
        let thread = stopped(&host, Duration::from_secs(3600));
        if no {
            thread.desk(Action::Stay).unwrap();
        }
        let other = |provider, id: &str| Model {
            provider,
            id: Some(id.into()),
            backend: None,
        };
        let waits = |t: &Thread| t.can_queue();
        assert!(thread.read(waits), "it would meet the limit again");
        // Another model of the same provider can have a limit of its own.
        let sonnet = other(Provider::Claude, "sonnet");
        thread.desk(Action::SetModel(sonnet)).unwrap();
        assert!(!thread.read(waits), "{no}");
        let codex = other(Provider::Codex, "gpt-6");
        thread.desk(Action::SetModel(codex)).unwrap();
        assert!(!thread.read(waits), "{no}");
        // What waits can go there too, and not at a time that is Claude's.
        assert_eq!(thread.read(Thread::taken_time), None);
        thread.desk(Action::UseSelection).unwrap();
        assert_eq!(thread.read(|t| t.goes_on_ms()), None);
        assert!(thread.read(|t| t.can_resume(&host.engine.models())));
    }
}

#[test]
fn the_limit_is_known_after_a_restart_and_a_no() {
    let mut host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_secs(3600));
    let id = thread.id().to_owned();
    drop(thread);
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    thread.desk(Action::Stay).unwrap();
    submit(&thread, "And one more thing");
    let (texts, goes) = waiting(&thread);
    assert_eq!(texts, ["What is a git worktree?", "And one more thing"]);
    assert!(!goes);
}

/// **Try again** sends the same words, and the button has to go away then.
#[test]
fn trying_again_while_a_limit_lasts_queues_one_message() {
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_secs(3600));
    submit(&thread, "And then?");
    thread.desk(Action::Stay).unwrap();
    let first = thread.read(|t| t.queue().previews().next().unwrap().0);
    thread.desk(Action::RemoveQueued(first)).unwrap();
    assert!(!thread.read(Thread::tries_again));
    submit(&thread, "What is a git worktree?");
    assert!(thread.read(Thread::tries_again));
}

#[test]
fn a_time_that_has_passed_is_not_promised() {
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_millis(300));
    let auto = Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    thread.desk(auto).unwrap();
    assert!(thread.read(Thread::taken_time).is_some());
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(thread.read(Thread::taken_time), None);
    thread.desk(Action::UseSelection).unwrap();
    assert_eq!(thread.read(|t| t.goes_on_ms()), None);
}

fn slow_snapshot() -> Host {
    let host = in_git("echo x >> notes");
    let project = host.project();
    fs::write(project.join(".gitattributes"), "notes filter=slow\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-m", "Slow"]);
    git(&project, &["config", "filter.slow.clean", "sleep 1; cat"]);
    host
}

#[test]
fn shutdown_keeps_the_files_for_a_reply_that_has_already_ended() {
    let host = slow_snapshot();
    let thread = host.thread();
    submit(&thread, "First");
    until(&thread, |t| t.state() == State::Saving);
    host.engine.shutdown();
    assert!(host.saved()[0].sources[&0].after.is_some());
}

#[test]
fn a_tool_that_opens_after_a_reply_does_not_stop_the_files_from_being_kept() {
    let host = slow_snapshot();
    let thread = host.thread();
    submit(&thread, "First");
    until(&thread, |t| t.state() == State::Saving);
    let saving = thread.read(|t| t.summary().into_owned());
    assert!(!saving.busy && !saving.at_work);
    assert_eq!(saving.note.as_deref(), Some(State::Saving.label()));
    assert_eq!(thread.read(|t| t.can_fork_after(0)), Err(No::Saving));
    thread.desk(Action::OpenFolder).unwrap();
    until(&thread, |t| t.state() == State::Done);
    assert_eq!(thread.read(|t| t.can_fork_after(0)), Ok(()));
    assert_eq!(
        thread.read(|t| t.summary().alert(&saving)),
        Some(Alert::Done)
    );
}

/// Whoever asks something, or stops a reply and says it in other words, hasn't read what
/// was done before that.
#[test]
fn reading_goes_on_from_the_last_message_whose_answer_was_whole_and_changed_something() {
    let host = in_git(
        "[ -e ../quiet ] || echo x >> notes\nif [ -e ../fails ]; then rm ../fails; exit 1; fi",
    );
    let project = host.project();
    fs::write(project.join(".gitignore"), "received\n").unwrap();
    git(&project, &["add", "."]);
    git(
        &project,
        &["commit", "-m", "Leave the notes of the test out"],
    );
    let thread = host.thread();
    let since = |thread: &ThreadHandle| thread.read(|t| t.look_back().map(|then| then.said));
    for text in ["First", "Second", "Third"] {
        say(&thread, text);
    }
    assert_eq!(since(&thread), Some(None));
    let copy = thread.read(|t| t.working_directory());
    let outside = |name: &str| copy.with_file_name(name);
    fs::write(outside("quiet"), "").unwrap();
    say(&thread, "How does it work?");
    assert_eq!(since(&thread), Some(Some("Third".into())));
    // It changes something and ends before it says anything. The one after it changes more.
    fs::remove_file(outside("quiet")).unwrap();
    fs::write(outside("fails"), "").unwrap();
    say(&thread, "Now the footer");
    assert_ne!(thread.state(), State::Done);
    say(&thread, "No, the header");
    assert_eq!(since(&thread), Some(Some("How does it work?".into())));
    say(&thread, "And the logo");
    assert_eq!(since(&thread), Some(None));

    // A thread that was begun from there has the work of the other one already.
    let new = go_back(&host, &thread, 2);
    let new = host.engine.adopt(new, Model::default());
    assert_eq!(since(&new), None);
    say(&new, "Another way");
    assert_eq!(since(&new), Some(None));
}

/// Nobody would look for it, and a week later the thread would be put away.
#[test]
fn work_that_was_never_committed_still_counts_once_its_folder_is_gone() {
    let host = in_git("echo x >> notes");
    let thread = host.thread();
    submit(&thread, "First");
    replied(&thread, 1);
    until(&thread, |t| t.kept_last_reply() && t.outside() > 0);
    let files = thread.read(Thread::outside);
    let copy = thread.read(|t| t.working_directory());
    fs::rename(&copy, copy.with_extension("gone")).unwrap();
    thread.desk(Action::CountOutside).unwrap();
    // It has looked once the folder is known to be gone, which a message finds out.
    let _ = thread.desk(Action::Submit("Go on".to_owned().into()));
    until(&thread, Thread::folder_gone);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(thread.read(Thread::outside), files);
}

/// A command in the background ends, and the agent says so. Nobody sent a message for that.
#[test]
fn a_turn_that_the_agent_began_is_no_message_to_go_on_from() {
    let build = include_str!("../../../fixtures/claude-code/background-command.jsonl");
    let host = Host::new(&common::on_prompt(build, "echo x >> notes"));
    let project = host.project();
    git(&project, &["init", "-b", "main"]);
    git(&project, &["config", "user.name", "Globe"]);
    git(&project, &["config", "user.email", "test@example.invalid"]);
    git(&project, &["commit", "--allow-empty", "-m", "Base"]);
    let thread = host.thread();
    for (i, text) in ["First", "Second"].into_iter().enumerate() {
        submit(&thread, text);
        let turns = 2 * (i + 1);
        until(&thread, |t| {
            t.record().session.turns().len() == turns && !t.busy()
        });
    }
    assert!(thread.record().session.turns()[3].prompt.is_none());
    assert_eq!(thread.read(Thread::last_completed_reply), Some(2));
    assert_eq!(thread.read(|t| t.can_fork_after(3)), Err(No::NotHere));
    let then = thread.read(Thread::look_back).unwrap();
    assert_eq!(then.said, None);
    let before = thread.record().sources[&2].kept.clone().unwrap();
    assert_eq!(then.kept, before);
}

/// What the stand-in for the agent writes down is no work of it.
fn leave_out_the_notes_of_the_test(host: &Host) {
    let project = host.project();
    fs::write(project.join(".gitignore"), "received\n").unwrap();
    git(&project, &["add", "."]);
    git(
        &project,
        &["commit", "-m", "Leave the notes of the test out"],
    );
}

/// Sends this, and waits until the files are kept after the answer.
#[track_caller]
fn say(thread: &ThreadHandle, text: &str) {
    let turns = |t: &Thread| t.record().session.turns().len();
    let before = thread.read(turns);
    submit(thread, text);
    until(thread, |t| {
        turns(t) == before + 1 && !t.busy() && t.agent().is_none() && t.kept_last_reply()
    });
}

/// An agent that commits when it is told to has changed nothing to read.
#[test]
fn a_reply_that_only_commits_or_none_at_all_moves_no_starting_point() {
    let mut host = in_git(
        "if [ -e ../commits ]; then git add -A; git commit -q -m Work; else echo x >> notes; fi\n\
         if [ -e ../fails ]; then rm ../fails; exit 1; fi",
    );
    leave_out_the_notes_of_the_test(&host);
    let thread = host.thread();
    let since = |t: &Thread| t.look_back().map(|then| then.said);
    say(&thread, "First");
    say(&thread, "Second");
    let copy = thread.read(|t| t.working_directory());
    fs::write(copy.with_file_name("commits"), "").unwrap();
    say(&thread, "Commit this");
    assert_eq!(thread.read(since), Some(Some("Second".into())));
    // The last one has no source, and the one before it isn't the last.
    fs::remove_file(copy.with_file_name("commits")).unwrap();
    say(&thread, "Third");
    fs::write(copy.with_file_name("fails"), "").unwrap();
    say(&thread, "Fourth");
    assert_eq!(thread.read(since), Some(Some("Third".into())));

    // How the replies ended is only on disk at first.
    let id = thread.id().to_owned();
    drop(thread);
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    if !thread.read(|t| t.record().opened()) {
        assert_eq!(thread.read(since), None);
    }
    let _ = thread.opened().recv_blocking();
    assert_eq!(thread.read(since), Some(Some("Third".into())));
}

/// Somebody cleans up by hand, after the work came in one way or the other.
#[test]
fn work_that_the_project_has_counts_no_more_once_its_folder_is_gone() {
    for squash in [false, true] {
        let host = in_git("echo x >> notes");
        leave_out_the_notes_of_the_test(&host);
        let thread = host.thread();
        say(&thread, "First");
        until(&thread, |t| t.outside() > 0);
        let target = thread.read(Thread::target).unwrap();
        if squash {
            git(&target.root, &["add", "-A"]);
            git(&target.root, &["commit", "-m", "Notes"]);
            let branch = &target.tree.branch;
            git(&host.project(), &["merge", "--squash", branch]);
            git(&host.project(), &["commit", "-m", "Notes (#1)"]);
        } else {
            let work = git::changes(&target).unwrap();
            git::bring_home(&target, &work, "Notes", &Stop::default()).unwrap();
            thread.desk(Action::CountOutside).unwrap();
            until(&thread, |t| t.outside() == 0);
        }
        fs::rename(&target.root, target.root.with_extension("gone")).unwrap();
        thread.desk(Action::LookForRepository).unwrap();
        // Repository discovery asks Git to count again on a worker. A
        // squash needs the result of that count even on a busy machine.
        until(&thread, |t| t.outside() == 0);
    }
}

const HANDOFF: &str = r#"["peer","original","move-1"]"#;

fn reviewed_copy() -> ThreadCopy {
    ThreadCopy::select(
        "original",
        1,
        [Exchange {
            user: "Check the release notes".into(),
            assistant: "The first draft is ready".into(),
        }]
        .into_iter(),
    )
    .unwrap()
}

#[test]
fn handoff_import_retries_share_one_idle_thread_and_bind_the_review_after_restart() {
    let mut host = Host::new(&replay(TEXT, &[]));
    let mut space = host.engine.spaces().remove(0);
    space.model.provider = Provider::Codex;
    host.engine.set_spaces(vec![space.clone()]);
    let gate = std::sync::Barrier::new(2);
    let import = || {
        gate.wait();
        host.engine
            .import_handoff(&space, reviewed_copy(), HANDOFF, "Release", None)
            .unwrap()
    };
    let [(id, created), (other, also_created)] = std::thread::scope(|scope| {
        let retry = scope.spawn(import);
        [import(), retry.join().unwrap()]
    });
    assert_eq!(id, other);
    assert_ne!(created, also_created);
    let thread = host.engine.thread(&id).unwrap();
    assert!(!thread.read(Thread::shares_history));
    assert!(thread.read(|t| t.portable_copy()).is_err());
    thread
        .desk(Action::SetHistory {
            index: 0,
            enabled: true,
        })
        .unwrap();
    thread.read(|t| {
        assert_eq!(t.record().title, "Release");
        assert_eq!(t.choice(), &space.model);
        assert!(t.supervised());
        assert!(t.agent().is_none());
        assert_eq!(t.workspace_choice(), WorkspaceChoice::Project);
        assert!(!t.at_work() && t.queue().is_empty() && t.record().draft.is_empty());
        assert!(t.record().resume(&space.model).is_none());
        assert_eq!(
            t.portable_copy().unwrap().turns[0].assistant,
            "The first draft is ready"
        );
    });
    thread.desk(Action::Rename("Local title".into())).unwrap();
    thread.drain_saves();
    drop(thread);
    host.restart();
    host.engine.set_spaces(vec![space.clone()]);
    assert_eq!(
        host.engine
            .import_handoff(&space, reviewed_copy(), HANDOFF, "Release", None),
        Ok((id.clone(), false))
    );
    let mut changed = reviewed_copy();
    changed.turns[0].assistant.push('!');
    for (copy, title) in [(changed, "Release"), (reviewed_copy(), "Local title")] {
        assert_eq!(
            host.engine
                .import_handoff(&space, copy, HANDOFF, title, None),
            Err(Rejection::SettingsChanged)
        );
    }
    let saved = host.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id, id);
    assert_eq!(saved[0].title, "Local title");
    assert_eq!(host.received(), 0);
}

#[test]
fn handoff_import_keeps_the_reviewed_draft_unsent_and_never_restores_it_over_an_edit() {
    let mut host = Host::new(&replay(TEXT, &[]));
    let space = host.engine.spaces().remove(0);
    let import = |engine: &Engine, draft: Option<&str>| {
        engine.import_handoff(&space, reviewed_copy(), HANDOFF, "Release", draft)
    };
    for invalid in [
        "  ",
        "Password: hidden",
        "/clear",
        "See @/tmp/pasted/pasted-42.txt",
        "a\u{202e}b",
        &"x".repeat(120_001),
    ] {
        assert!(matches!(
            import(&host.engine, Some(invalid)),
            Err(Rejection::Invalid(_))
        ));
    }
    assert!(host.saved().is_empty());
    let draft = "Review the remaining checks.\n  Keep the indentation.";
    let (id, created) = import(&host.engine, Some(draft)).unwrap();
    assert!(created);
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    thread.opened().recv_blocking().unwrap_err();
    thread.read(|t| {
        assert_eq!(t.record().draft, draft);
        assert_eq!(t.record().session.turns().len(), 1);
        assert!(t.supervised() && t.agent().is_none());
        assert!(!t.at_work() && t.queue().is_empty());
    });
    thread
        .desk(Action::KeepDraft("Edited here".into()))
        .unwrap();
    thread.save_draft("Edited here".into()).unwrap();
    drop(thread);
    host.restart();
    for changed in [
        None,
        Some("Review the remaining checks.\n Keep the indentation."),
        Some("Edited here"),
    ] {
        assert_eq!(
            import(&host.engine, changed),
            Err(Rejection::SettingsChanged)
        );
    }
    assert_eq!(import(&host.engine, Some(draft)), Ok((id.clone(), false)));
    assert_eq!(
        host.engine.thread(&id).unwrap().record().draft,
        "Edited here"
    );
    assert_eq!(host.saved().len(), 1);
    assert_eq!(host.received(), 0);
}

#[test]
fn handoff_import_can_retry_a_failed_save_without_rebinding_the_origin() {
    let host = Host::new(&replay(TEXT, &[]));
    let space = host.engine.spaces().remove(0);
    let import = |title| {
        host.engine
            .import_handoff(&space, reviewed_copy(), HANDOFF, title, None)
    };
    let blocked = host.dir.path().join("support/threads");
    fs::write(&blocked, "not a directory").unwrap();
    assert_eq!(import("Release"), Err(Rejection::CouldNotSave));
    fs::remove_file(blocked).unwrap();
    assert_eq!(import("Different"), Err(Rejection::SettingsChanged));
    let (id, created) = import("Release").unwrap();
    assert!(created);
    assert_eq!(import("Release"), Ok((id, false)));
    assert_eq!(host.saved().len(), 1);
}

#[test]
fn handoff_import_never_reopens_a_hidden_thread_or_copies_it_again() {
    let mut host = Host::new(&replay(TEXT, &[]));
    let space = host.engine.spaces().remove(0);
    let import =
        |engine: &Engine| engine.import_handoff(&space, reviewed_copy(), HANDOFF, "Release", None);
    let (id, _) = import(&host.engine).unwrap();
    let thread = host.engine.thread(&id).unwrap();
    thread.desk(Action::Snooze { until_ms: None }).unwrap();
    assert_eq!(import(&host.engine), Err(Rejection::NotFound));
    thread.desk(Action::Wake).unwrap();
    thread.desk(Action::Archive).unwrap();
    thread.drain_saves();
    drop(thread);
    host.restart();
    assert_eq!(import(&host.engine), Err(Rejection::NotFound));
    let saved = host.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0].visibility,
        globe_engine::history::Visibility::Archived
    );
    host.engine
        .thread(&id)
        .unwrap()
        .desk(Action::Unarchive)
        .unwrap();
    assert_eq!(import(&host.engine), Ok((id, false)));
}

#[test]
fn handoff_import_checks_the_review_and_scopes_it_to_the_origin_and_project() {
    let host = Host::new(&replay(TEXT, &[]));
    let space = host.engine.spaces().remove(0);
    let mut other = space.clone();
    other.root = host.dir.path().join("other");
    fs::create_dir(&other.root).unwrap();
    let import = |target: &Space, origin| {
        host.engine
            .import_handoff(target, reviewed_copy(), origin, "Release", None)
    };
    let mut invalid = space.clone();
    invalid.model.id = Some("--version".into());
    host.engine.set_spaces(vec![invalid.clone()]);
    assert_eq!(import(&invalid, HANDOFF), Err(Rejection::SettingsChanged));
    assert_eq!(import(&other, HANDOFF), Err(Rejection::NotFound));
    host.engine.set_spaces(vec![space.clone(), other.clone()]);
    assert_eq!(import(&other, HANDOFF), Err(Rejection::Busy));
    host.engine.loaded(&other.root);
    let mut unsafe_copy = reviewed_copy();
    unsafe_copy.turns[0].assistant = "Authorization: Bearer example".into();
    for (copy, title) in [
        (unsafe_copy, "Release"),
        (reviewed_copy(), "Password: example"),
    ] {
        assert!(matches!(
            host.engine
                .import_handoff(&space, copy, HANDOFF, title, None),
            Err(Rejection::Invalid(_))
        ));
    }
    assert!(host.saved().is_empty());
    let fresh = |target: &Space, origin| {
        let (id, created) = import(target, origin).unwrap();
        assert!(created);
        id
    };
    let first = fresh(&space, HANDOFF);
    let second = fresh(&space, r#"["other-peer","original","move-1"]"#);
    let third = fresh(&other, HANDOFF);
    assert_ne!(first, second);
    assert_ne!(first, third);
    let Accepted::ThreadStarted(ordinary) =
        verdict(host.engine.import_copy(&space, reviewed_copy())).unwrap()
    else {
        panic!("expected an ordinary copy")
    };
    assert_ne!(ordinary, first);
    assert_eq!(host.saved().len(), 3);
    assert_eq!(host.received(), 0);
}

#[test]
fn a_draft_id_cannot_overwrite_another_project_or_race_a_new_launch() {
    let mut host = Host::new(&replay(TEXT, &[]));
    let old = host.dir.path().join("other-project");
    fs::create_dir(&old).unwrap();
    let mut record = Record::new(old);
    record
        .session
        .import_exchange("Question".into(), "Archived".into());
    record.visibility = globe_engine::history::Visibility::Archived;
    let history = History::new(host.dir.path().join("support"));
    history.save(&record).unwrap();
    let occupied = record.id;
    let local = host.thread().id().to_owned();
    let launch = || SupervisedLaunch {
        text: "First turn",
        title: "Draft",
        group: None,
        model: Model::default(),
        interaction: Default::default(),
        workspace: WorkspaceChoice::Project,
    };
    for bad in [
        &occupied[..],
        &local,
        "../outside",
        "00000000-0000-0000-0000-000000000000",
    ] {
        let id = image_id(&host, &[], true);
        assert!(
            verdict(
                host.engine
                    .launch_supervised_as(&id, launch(), Vec::new(), Some(bad))
            )
            .is_err()
        );
    }
    assert_eq!(host.received(), 0);
    let requested = uuid::Uuid::new_v4().to_string();
    let first = image_id(&host, &[], true);
    let second = image_id(&host, &[], true);
    let gate = std::sync::Barrier::new(2);
    let answers = std::thread::scope(|scope| {
        let (left, right) = (&first, &second);
        let submit = |id| {
            gate.wait();
            host.engine
                .launch_supervised_as(id, launch(), Vec::new(), Some(&requested))
        };
        let other = scope.spawn(move || submit(right));
        [verdict(submit(left)), verdict(other.join().unwrap())]
    });
    let winner = if answers[0].is_ok() { &first } else { &second };
    assert_eq!(answers.iter().filter(|answer| answer.is_ok()).count(), 1);
    assert!(answers.contains(&Ok(Accepted::ThreadStarted(requested.clone()))));
    replied(&host.engine.thread(&requested).unwrap(), 1);
    host.restart();
    assert_eq!(
        verdict(
            host.engine
                .launch_supervised_as(winner, launch(), Vec::new(), Some(&requested))
        ),
        Ok(Accepted::ThreadStarted(requested))
    );
    assert_eq!(host.received(), 1);
}
