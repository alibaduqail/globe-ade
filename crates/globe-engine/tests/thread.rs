//! A thread runs with no window: this owner carries out its effects on the test's
//! own thread, with the recorded Claude Code exchanges as its CLI.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;
#[path = "thread/goals.rs"]
mod goals;

use async_channel::Receiver;
use common::{RESULT, replay};
use globe_core::{
    claude,
    runtime::{Own, Permissions, Update},
    session::{
        BlockContent, Command, Decision, Event, ItemContent, Outcome, Picture, Task, TurnState,
    },
};
use globe_engine::{
    accounts::Provider,
    archive::Worker,
    history::{History, Record, Source},
    models::{Catalog, LocalAgent, Model},
    thread::{Effect, Message, Refusal, Reply, State, Thread},
};
use std::{
    fs, thread,
    time::{Duration, Instant},
};

const TEXT: &str = include_str!("../../../fixtures/claude-code/text.jsonl");

struct Owner {
    thread: Thread,
    catalog: Catalog,
    agent: Option<(u64, Receiver<Update>)>,
    /// The prompts the thread said the agent has.
    sent: Vec<String>,
    worker: Worker,
    dir: tempfile::TempDir,
}

impl Owner {
    /// A new thread whose CLI is this script.
    fn new(script: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("replay");
        globe_testing::script(&program, script);
        let worker = Worker::start(dir.path().join("support"));
        let record = Record::new(dir.path().to_owned());
        let mut thread = Thread::new(record, Some(worker.archive.clone()), Model::default());
        thread.use_program(program);
        Self {
            thread,
            catalog: Catalog::loading(),
            agent: None,
            sent: Vec::new(),
            worker,
            dir,
        }
    }

    /// Does what the thread asks, as its owner must.
    fn carry_out(&mut self) {
        loop {
            let effects = self.thread.take_effects();
            if effects.is_empty() {
                return;
            }
            for effect in effects {
                match effect {
                    Effect::Agent(id, updates) => self.agent = Some((id, updates)),
                    Effect::Save(reply) => {
                        let saved = matches!(reply.recv_blocking(), Ok(Ok(())));
                        let saved = saved.then_some(()).ok_or("No space left".to_owned());
                        self.thread.saved(saved);
                    }
                    Effect::Open(archive, transcript) => {
                        let read = archive.open(transcript);
                        self.thread.opened(&self.catalog, read);
                    }
                    Effect::Sent(prompt) => self.sent.push(prompt.text),
                    Effect::Record(reply) => {
                        let saved = reply.recv_blocking().unwrap();
                        self.thread.recorded(&self.catalog, saved);
                    }
                    Effect::Changed
                    | Effect::Opened
                    | Effect::Taken { .. }
                    | Effect::Declined(_)
                    | Effect::Limits(..) => {}
                    Effect::Check(..)
                    | Effect::Create(_)
                    | Effect::Keep(..)
                    | Effect::Wait(_)
                    | Effect::Look(_)
                    | Effect::Count(_)
                    | Effect::Moved
                    | Effect::Ready(_) => {
                        panic!("a folder outside Git needs no step")
                    }
                }
            }
        }
    }

    /// Quits, and opens the thread again from its file.
    fn restart(&mut self) {
        self.thread.shutdown();
        self.worker.finish();
        let support = self.dir.path().join("support");
        self.worker = Worker::start(support);
        let listing = self.worker.archive.load(self.dir.path().into(), None);
        let saved = listing.recv_blocking().unwrap().unwrap().records;
        let archive = Some(self.worker.archive.clone());
        self.thread = Thread::new(saved[0].clone(), archive, Model::default());
        self.thread.use_program(self.dir.path().join("replay"));
        self.agent = None;
    }

    /// Reads the transcript, as showing the thread does.
    fn open(&mut self) {
        assert!(!self.thread.record().opened());
        self.thread.open_transcript();
        self.carry_out();
        assert!(self.thread.record().opened());
    }

    fn submit(&mut self, message: impl Into<Message>) {
        self.thread.submit(&self.catalog, message).unwrap();
        self.carry_out();
    }

    /// Feeds the thread what its agent says until `done`.
    fn run_until(&mut self, done: impl Fn(&Thread) -> bool) {
        while !done(&self.thread) {
            let (id, updates) = self.agent.clone().expect("an agent has started");
            let update = updates.recv_blocking().expect("the agent still talks");
            if self.thread.agent() == Some(id) {
                let _ = self.thread.receive(&self.catalog, [update]);
                self.carry_out();
            }
        }
    }

    /// Takes a picture out of the composer.
    fn discard(&mut self, picture: &Picture) {
        self.thread.discard(picture);
        self.thread.drain_saves();
    }

    /// Prevent the metadata rename while leaving the pictures folder writable.
    fn fail_save(&mut self, edit: impl FnOnce(&mut Owner)) {
        let folder = self.thread.pictures_folder().unwrap();
        let meta = folder.with_file_name("meta.json");
        let backup = folder.with_file_name("previous");
        fs::rename(&meta, &backup).unwrap();
        fs::create_dir(&meta).unwrap();
        edit(self);
        self.carry_out();
        self.thread.drain_saves();
        assert!(self.thread.save_error().is_some());
        fs::remove_dir(&meta).unwrap();
        fs::rename(&backup, &meta).unwrap();
    }

    /// The lines the CLI was sent.
    fn received(&self) -> Vec<Command> {
        fs::read_to_string(self.dir.path().join("received"))
            .unwrap()
            .lines()
            .map(|line| claude::parse_host_line(line).unwrap().command)
            .collect()
    }

    fn reply(&self) -> String {
        reply(self.thread.record())
    }
}

fn reply(record: &Record) -> String {
    let turn = record.session.turns().last().unwrap();
    turn.items
        .iter()
        .filter_map(|item| match &item.content {
            ItemContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_prompt_gets_a_finished_reply_and_is_saved() {
    let mut owner = Owner::new(&replay(TEXT, &[]));
    owner.submit("What is a git worktree?");
    assert!(owner.thread.busy());
    owner.run_until(|thread| !thread.busy());
    assert_eq!(owner.thread.state(), State::Done);
    assert_eq!(owner.sent, ["What is a git worktree?"]);
    let reply = owner.reply();
    assert!(!reply.is_empty());
    owner.thread.shutdown();
    owner.worker.finish();
    let saved = History::new(owner.dir.path().join("support"))
        .load(owner.dir.path())
        .unwrap();
    assert_eq!(self::reply(&saved[0]), reply);
}

#[test]
fn submitting_to_a_listed_thread_waits_for_the_transcript_before_launching() {
    let mut owner = Owner::new(&replay(TEXT, &[]));
    owner.submit("What is a git worktree?");
    owner.run_until(|t| !t.busy());
    owner.restart();
    assert!(!owner.thread.record().opened());
    owner.thread.submit(&owner.catalog, "And now?").unwrap();
    assert_eq!(owner.thread.preparing(), Some("Opening…"));
    assert!(owner.thread.agent().is_none());
    owner.carry_out();
    owner.run_until(|t| !t.busy());
    assert_eq!(owner.sent, ["What is a git worktree?", "And now?"]);
    assert_eq!(owner.thread.record().session.turns().len(), 2);
}

#[test]
fn a_queued_prompt_goes_out_when_the_reply_ends() {
    let two = include_str!("../../../fixtures/claude-code/two-turns.jsonl");
    let mut owner = Owner::new(&replay(two, &[RESULT]));
    owner.submit("Reply with only the word: one.");
    owner.run_until(replying);
    owner.submit("Reply with only the word: two.");
    assert_eq!(owner.thread.queue().len(), 1);
    fs::write(owner.dir.path().join("release"), "").unwrap();
    owner.run_until(|thread| thread.record().session.turns().len() == 2 && !thread.busy());
    assert!(owner.thread.queue().is_empty());
    assert_eq!(owner.received().len(), 2);
    // Only a prompt that never waited is reported as sent.
    assert_eq!(owner.sent, ["Reply with only the word: one."]);
    assert_eq!(owner.thread.state(), State::Done);
}

#[test]
fn delivering_a_queued_prompt_preserves_a_new_draft_with_the_same_words() {
    let two = include_str!("../../../fixtures/claude-code/two-turns.jsonl");
    for draft in ["Next", "Next\n\nNew details", "Next topic"] {
        let mut owner = Owner::new(&replay(two, &[RESULT]));
        owner.submit("First");
        owner.run_until(replying);
        owner.thread.keep_draft("Next");
        owner.submit("Next");
        assert!(owner.thread.record().draft.is_empty());
        owner.thread.keep_draft(draft);
        owner.thread.save();
        owner.carry_out();
        assert_eq!(read_back(&owner).record().draft, draft);

        fs::write(owner.dir.path().join("release"), "").unwrap();
        owner.run_until(|thread| turns(thread) == 2 && !thread.busy());
        owner.restart();
        owner.open();
        assert!(owner.thread.queue().is_empty());
        assert_eq!(
            owner.thread.record().session.turns()[1].prompt.as_deref(),
            Some("Next")
        );
        assert_eq!(owner.thread.record().draft, draft);
    }
}

/// What a new process finds on disk of the thread.
fn read_back(owner: &Owner) -> Thread {
    let history = History::new(owner.dir.path().join("support"));
    let record = history.load(owner.dir.path()).unwrap().remove(0);
    Thread::new(record, None, Model::default())
}

#[test]
fn a_crash_as_a_queued_prompt_goes_out_is_told_from_one_that_only_waited() {
    let two = include_str!("../../../fixtures/claude-code/two-turns.jsonl");
    let mut owner = Owner::new(&replay(two, &[RESULT]));
    owner.submit("Reply with only the word: one.");
    owner.run_until(replying);
    owner.submit("Reply with only the word: two.");
    owner.thread.drain_saves();
    let waited = read_back(&owner);
    assert!(waited.queue().paused() && !waited.queue().may_have_gone());

    fs::write(owner.dir.path().join("release"), "").unwrap();
    // Stops before the thread's next effects, which lead to the agent.
    while !owner.thread.queue().sending() {
        owner.carry_out();
        let update = owner.agent.as_ref().unwrap().1.recv_blocking().unwrap();
        let _ = owner.thread.receive(&owner.catalog, [update]);
    }
    assert_eq!(owner.received().len(), 1, "it went out already");
    owner.thread.drain_saves();
    let crashed = read_back(&owner);
    assert_eq!(crashed.queue().len(), 1);
    assert!(crashed.queue().paused() && crashed.queue().may_have_gone());

    // Quitting ends the agent first, so then it is certain.
    owner.thread.shutdown();
    owner.worker.finish();
    let quit = read_back(&owner);
    assert_eq!(quit.queue().len(), 1);
    assert!(!quit.queue().may_have_gone());
}

/// Such as a tool that needs a worktree, or files that can't be listed.
#[test]
fn a_notice_about_something_else_does_not_hold_the_queue() {
    let two = include_str!("../../../fixtures/claude-code/two-turns.jsonl");
    let mut owner = Owner::new(&replay(two, &[RESULT]));
    owner.submit("Reply with only the word: one.");
    owner.run_until(replying);
    owner.submit("Reply with only the word: two.");
    owner.thread.report("Open GitHub elsewhere.".into());
    assert_eq!(owner.thread.error(), Some("Open GitHub elsewhere."));
    fs::write(owner.dir.path().join("release"), "").unwrap();
    let ended = |thread: &Thread| {
        let first = &thread.record().session.turns()[0];
        matches!(first.state, TurnState::Finished(_))
    };
    owner.run_until(ended);
    assert!(!owner.thread.queue().paused());
    owner.run_until(|thread| turns(thread) == 2 && !thread.busy());
    assert_eq!(owner.thread.state(), State::Done);
}

#[test]
fn a_queued_prompt_survives_a_restart_and_waits_for_the_user() {
    let mut owner = Owner::new(&replay(TEXT, &[RESULT]));
    owner.submit("What is a git worktree?");
    owner.run_until(|thread| {
        let begun = !thread.record().session.turns().is_empty();
        begun && !reply(thread.record()).is_empty()
    });
    // The text leaves the draft and joins the queue in one save.
    owner.thread.keep_draft("And a branch?");
    owner.submit("And a branch?");
    owner.submit("And a tag?");
    assert_eq!(owner.thread.record().draft, "");
    owner.restart();
    assert!(!owner.thread.busy());
    assert!(owner.thread.queue().paused());
    assert_eq!(waiting(&owner.thread), ["And a branch?", "And a tag?"]);
    assert_eq!(owner.received().len(), 1);

    owner.thread.resume_queue(&owner.catalog).unwrap();
    owner.carry_out();
    owner.run_until(|thread| thread.queue().len() == 1);
    owner.restart();
    owner.open();
    // The first one has its turn, so it does not wait any more.
    assert_eq!(waiting(&owner.thread), ["And a tag?"]);
    let turn = owner.thread.record().session.turns().last().unwrap();
    assert_eq!(turn.prompt.as_deref(), Some("And a branch?"));

    let catalog = owner.catalog.clone();
    owner
        .thread
        .rewrite_queued(&catalog, 0, "And a note?")
        .unwrap();
    owner.restart();
    assert_eq!(waiting(&owner.thread), ["And a note?"]);
    owner.thread.remove_queued(&owner.catalog, 0).unwrap();
    owner.restart();
    assert!(owner.thread.queue().is_empty());
}

fn waiting(thread: &Thread) -> Vec<&str> {
    let prompts = thread.queue().prompts();
    prompts.map(|(_, message)| &*message.text).collect()
}

#[test]
fn a_picture_goes_with_its_prompt_and_its_file_stays_while_a_message_shows_it() {
    let mut owner = Owner::new(&replay(TEXT, &[RESULT]));
    let folder = owner.thread.pictures_folder().unwrap();
    fs::create_dir_all(&folder).unwrap();
    let shows = |text: &str, file: &str| {
        fs::write(folder.join(file), "a picture").unwrap();
        Message {
            text: text.into(),
            pictures: vec![Picture {
                document: None,
                file: file.into(),
                width: 2,
                height: 1,
            }],
        }
    };
    let (first, second) = (shows("", "a.png"), shows("Compare it", "b.png"));
    owner.thread.keep_draft(first.clone().then(second.clone()));
    assert_eq!(owner.thread.state(), State::Draft);
    owner.submit(first.clone());
    owner.run_until(replying);
    assert_eq!(owner.thread.record().title, "About a picture");
    assert_eq!(owner.thread.record().draft_message(), second);
    owner.submit(second.clone());
    assert_eq!(owner.thread.record().draft_message(), Message::default());

    owner.restart();
    owner.open();
    let session = &owner.thread.record().session;
    assert_eq!(session.turns()[0].pictures, first.pictures);
    let catalog = owner.catalog.clone();
    let queue = |owner: &Owner| -> Vec<_> {
        let prompts = owner.thread.queue().prompts();
        prompts.map(|(_, message)| message.clone()).collect()
    };
    assert_eq!(queue(&owner), std::slice::from_ref(&second));
    // New words leave the picture where it is.
    owner.thread.rewrite_queued(&catalog, 0, "").unwrap();
    assert_eq!(queue(&owner)[0].pictures, second.pictures);

    // Brought back into the composer and taken out again, as Edit message can.
    owner.thread.keep_draft(first.clone());
    owner.thread.keep_draft("");
    owner.discard(&first.pictures[0]);
    owner.discard(&second.pictures[0]);
    assert!(folder.join("a.png").exists() && folder.join("b.png").exists());
    owner.thread.remove_queued(&owner.catalog, 0).unwrap();
    owner.thread.drain_saves();
    assert!(folder.join("a.png").exists() && !folder.join("b.png").exists());
}

#[test]
fn a_removed_picture_stays_until_the_draft_without_it_is_saved() {
    for failed_save in [false, true] {
        let mut owner = Owner::new(&replay(TEXT, &[]));
        let folder = owner.thread.pictures_folder().unwrap();
        fs::create_dir_all(&folder).unwrap();
        let picture = Picture {
            file: "a.png".into(),
            document: None,
            width: 2,
            height: 1,
        };
        let path = folder.join(&picture.file);
        fs::write(&path, "a picture").unwrap();
        let mut draft = Message::from("Please inspect");
        draft.pictures.push(picture.clone());
        owner.thread.keep_draft(draft.clone());
        owner.thread.save();
        owner.carry_out();
        assert_eq!(read_back(&owner).record().draft_message(), draft);

        owner.thread.keep_draft("Please inspect");
        if failed_save {
            owner.fail_save(|owner| {
                owner.thread.save();
                owner.discard(&picture);
            });
            assert_eq!(read_back(&owner).record().draft_message(), draft);
            assert_eq!(fs::read_to_string(&path).unwrap(), "a picture");
            owner.thread.save_if_dirty();
        } else {
            owner.discard(&picture);
        }
        owner.carry_out();
        assert_eq!(
            read_back(&owner).record().draft_message(),
            Message::from("Please inspect")
        );
        assert!(!path.exists());
    }
}

#[test]
fn retrying_a_queue_removal_keeps_a_picture_reused_in_the_draft() {
    let mut owner = Owner::new(&replay(TEXT, &[RESULT]));
    owner.submit("First");
    owner.run_until(replying);
    let folder = owner.thread.pictures_folder().unwrap();
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("second.png");
    fs::write(&path, "a picture").unwrap();
    let message = Message {
        text: "Second".into(),
        pictures: vec![Picture {
            file: "second.png".into(),
            document: None,
            width: 2,
            height: 1,
        }],
    };
    owner.submit(message.clone());
    owner.restart();
    owner.open();
    owner.fail_save(|owner| owner.thread.remove_queued(&owner.catalog, 0).unwrap());
    assert_eq!(read_back(&owner).queue().message(0), Some(&message));
    assert_eq!(fs::read_to_string(&path).unwrap(), "a picture");
    owner.thread.keep_draft(message.clone());
    owner.thread.save_if_dirty();
    owner.carry_out();
    let saved = read_back(&owner);
    assert!(saved.queue().is_empty());
    assert_eq!(saved.record().draft_message(), message);
    assert_eq!(fs::read_to_string(&path).unwrap(), "a picture");
}

#[test]
fn a_queued_message_is_rewritten_in_its_place_while_the_others_go_on() {
    let once = replay(TEXT, &[RESULT]);
    let always = once.replacen("set -eu\n", "set -eu\nwhile :; do\n", 1) + "done\n";
    let mut owner = Owner::new(&always);
    owner.submit("first");
    owner.run_until(replying);
    for text in ["second", "\n  third", "fourth"] {
        owner.submit(text);
    }
    let catalog = owner.catalog.clone();
    let queue = |owner: &Owner| {
        let previews = owner.thread.queue().previews();
        previews
            .map(|(n, text, _)| (n, text.to_owned()))
            .collect::<Vec<_>>()
    };
    let as_text = |list: &[(usize, &str)]| {
        let list = list.iter().map(|&(n, text)| (n, text.to_owned()));
        list.collect::<Vec<_>>()
    };
    assert_eq!(
        queue(&owner),
        as_text(&[(0, "second"), (1, "third"), (2, "fourth")])
    );
    owner.thread.hold_queued(&catalog, Some(1)).unwrap();
    assert!(!owner.thread.queue().paused());
    fs::write(owner.dir.path().join("release"), "").unwrap();
    // The second goes out, and then the queue waits for the new words.
    owner.run_until(|thread| turns(thread) == 2 && !thread.busy());
    assert!(!owner.thread.queue().paused());
    assert_eq!(queue(&owner), as_text(&[(1, "third"), (2, "fourth")]));
    assert_eq!(
        owner.thread.rewrite_queued(&catalog, 1, " "),
        Err(Refusal::Empty)
    );
    owner
        .thread
        .rewrite_queued(&catalog, 1, "third, but better")
        .unwrap();
    owner.thread.hold_queued(&catalog, None).unwrap();
    owner.carry_out();
    owner.run_until(|thread| turns(thread) == 4 && !thread.busy());
    let turns = owner.thread.record().session.turns();
    let sent: Vec<_> = turns.iter().filter_map(|t| t.prompt.as_deref()).collect();
    assert_eq!(sent, ["first", "second", "third, but better", "fourth"]);
}

/// In the recording a command ends in the background, and Claude Code replies to
/// that by itself just as the next prompt arrives.
#[test]
fn the_queue_goes_on_after_a_turn_that_the_agent_started_itself() {
    let crossed = include_str!("../../../fixtures/claude-code/background-prompt.jsonl");
    let once = replay(crossed, &[RESULT]);
    let always = once.replacen("set -eu\n", "set -eu\nwhile :; do\n", 1) + "done\n";
    let mut owner = Owner::new(&always);
    owner.submit("Run the build in the background.");
    owner.run_until(replying);
    owner.submit("Say hello.");
    owner.submit("Say it again.");
    fs::write(owner.dir.path().join("release"), "").unwrap();
    let last = |thread: &Thread| {
        let turn = thread.record().session.turns().last();
        turn.is_some_and(|turn| turn.prompt.as_deref() == Some("Say it again."))
    };
    owner.run_until(|thread| {
        assert!(!thread.queue().paused(), "nobody paused it");
        last(thread) && !thread.busy()
    });
    let turns = owner.thread.record().session.turns();
    let prompts: Vec<_> = turns.iter().map(|turn| turn.prompt.as_deref()).collect();
    let build = Some("Run the build in the background.");
    let hello = Some("Say hello.");
    assert_eq!(prompts, [build, None, hello, Some("Say it again.")]);
}

/// Its editor can be open when the reply ends, and the command bar can remove it.
#[test]
fn removing_the_message_that_holds_the_queue_sends_the_next_one() {
    let once = replay(TEXT, &[RESULT]);
    let always = once.replacen("set -eu\n", "set -eu\nwhile :; do\n", 1) + "done\n";
    let mut owner = Owner::new(&always);
    owner.submit("first");
    owner.run_until(replying);
    for text in ["second", "third", "fourth"] {
        owner.submit(text);
    }
    let catalog = owner.catalog.clone();
    owner.thread.hold_queued(&catalog, Some(0)).unwrap();
    fs::write(owner.dir.path().join("release"), "").unwrap();
    owner.run_until(|thread| !thread.busy());
    // Another one is held in its place, whether or not the first can go now.
    owner.thread.set_held(true);
    owner.thread.hold_queued(&catalog, Some(1)).unwrap();
    owner.thread.set_held(false);
    owner.thread.hold_queued(&catalog, Some(0)).unwrap();
    let _ = owner.thread.resume_queue(&catalog);
    owner.carry_out();
    assert_eq!(waiting(&owner.thread), ["second", "third", "fourth"]);
    owner.thread.remove_queued(&catalog, 0).unwrap();
    owner.carry_out();
    owner.run_until(|thread| turns(thread) == 3 && !thread.busy());
    let turns = owner.thread.record().session.turns();
    let sent: Vec<_> = turns.iter().filter_map(|t| t.prompt.as_deref()).collect();
    assert_eq!(sent, ["first", "third", "fourth"]);
}

/// A crash while the worktree is made must lose neither the prompt nor what
/// was typed meanwhile.
#[test]
fn words_typed_behind_a_prompt_on_its_way_are_still_the_draft() {
    let mut owner = Owner::new(&replay(TEXT, &[RESULT]));
    owner
        .thread
        .keep_draft(Message::from("first").then("and more".into()));
    owner.submit("first");
    assert_eq!(owner.thread.record().draft, "first\n\nand more");
    assert_eq!(owner.thread.summary().title, "first");
    assert!(!owner.thread.default_branch().contains("more"));
    owner.run_until(|thread| turns(thread) == 1);
    assert_eq!(owner.thread.record().draft, "and more");
}

#[test]
fn a_queued_prompt_that_went_out_as_globe_quit_does_not_wait_too() {
    let two = include_str!("../../../fixtures/claude-code/two-turns.jsonl");
    let mut owner = Owner::new(&replay(two, &[]));
    owner.submit("Reply with only the word: one.");
    owner.run_until(replying);
    owner.submit("Reply with only the word: two.");
    let draft = "Reply with only the word: two.\n\nNew details";
    owner.thread.keep_draft(draft);
    owner.run_until(|thread| thread.queue().sending() || thread.queue().is_empty());
    assert!(
        owner.thread.queue().sending(),
        "nobody has read that it went"
    );
    // The CLI says the rest and exits, and the owner reads none of it.
    let (_, updates) = owner.agent.clone().unwrap();
    while !updates.is_closed() {
        std::thread::yield_now();
    }
    owner.restart();
    owner.open();
    assert_eq!(owner.thread.record().session.turns().len(), 2);
    assert!(owner.thread.queue().is_empty());
    assert_eq!(owner.thread.record().draft, draft);
}

#[test]
fn a_request_is_allowed_or_denied() {
    for (fixture, allow) in [
        (
            include_str!("../../../fixtures/claude-code/permission-allow.jsonl"),
            true,
        ),
        (
            include_str!("../../../fixtures/claude-code/permission-deny.jsonl"),
            false,
        ),
    ] {
        let mut owner = Owner::new(&replay(fixture, &[]));
        owner.submit("Create hello.txt");
        owner.run_until(|thread| thread.request_id().is_some());
        assert_eq!(owner.thread.state(), State::Waiting);
        let request = owner.thread.request_id().unwrap();
        let answer = if allow {
            Reply::Allow {
                choices: Vec::new(),
            }
        } else {
            Reply::Deny { reason: None }
        };
        owner
            .thread
            .answer(&owner.catalog, &request, answer)
            .unwrap();
        owner.carry_out();
        // Another answer can't follow the first.
        let again = owner
            .thread
            .answer(&owner.catalog, &request, Reply::Deny { reason: None });
        assert_eq!(again, Err(Refusal::Answering));
        owner.run_until(|thread| !thread.busy());
        let Some(Command::Answer { decision, .. }) = owner.received().pop() else {
            panic!("no answer was sent");
        };
        assert_eq!(matches!(decision, Decision::Allow { .. }), allow);
        assert_eq!(owner.thread.state(), State::Done);
    }
}

#[test]
fn abandoned_and_tampered_question_files_never_reach_the_agent() {
    use globe_core::session::attachments::{AnswerFile, Media};
    use std::os::unix::fs::symlink;
    const ASK: &str = include_str!("../../../fixtures/claude-code/ask-question.jsonl");
    let mut owner = Owner::new(&replay(ASK, &[]));
    owner.submit("Choose");
    owner.run_until(|thread| thread.request_id().is_some());
    let request = owner.thread.request_id().unwrap();
    let target = owner.thread.answer_target().unwrap();
    let folder = owner
        .thread
        .pictures_folder()
        .unwrap()
        .with_file_name("answers");
    let mut file =
        AnswerFile::new(1, "answer.txt".into(), Media::File, b"private".to_vec()).unwrap();
    assert!(target.stage(std::slice::from_ref(&file)).is_err());
    file.info.question = 0;
    let elsewhere = owner.dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::create_dir_all(folder.parent().unwrap()).unwrap();
    symlink(&elsewhere, &folder).unwrap();
    assert!(target.stage(std::slice::from_ref(&file)).is_err());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    fs::remove_file(&folder).unwrap();
    let abandoned = target.stage(std::slice::from_ref(&file)).unwrap();
    let reply = Reply::WithFiles {
        choices: vec![vec![]],
        batch: abandoned.batch(),
    };
    drop(abandoned);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    assert!(
        owner
            .thread
            .answer(&owner.catalog, &request, reply)
            .is_err()
    );
    let staged = target.stage(std::slice::from_ref(&file)).unwrap();
    let staged_file = fs::read_dir(&folder)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join(format!("{}.txt", file.info.id));
    let outside = elsewhere.join("secret.txt");
    fs::write(&outside, b"foreign").unwrap();
    fs::remove_file(&staged_file).unwrap();
    symlink(&outside, &staged_file).unwrap();
    let reply = Reply::WithFiles {
        choices: vec![vec![]],
        batch: staged.batch(),
    };
    assert!(
        owner
            .thread
            .answer(&owner.catalog, &request, reply)
            .is_err()
    );
    drop(staged);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    assert_eq!(fs::read(&outside).unwrap(), b"foreign");
    owner
        .thread
        .answer(&owner.catalog, &request, Reply::Deny { reason: None })
        .unwrap();
    owner.carry_out();
    owner.run_until(|thread| !thread.busy());
    assert!(matches!(
        owner.received().last(),
        Some(Command::Answer {
            decision: Decision::Deny { .. },
            ..
        })
    ));
    assert!(
        owner.thread.record().session.turns()[0]
            .question_answers
            .is_empty()
    );
}

#[test]
fn question_files_reach_only_the_requested_answer_and_survive_reopening() {
    use globe_core::session::attachments::{AnswerFile, Media};
    use std::os::unix::fs::PermissionsExt;
    const QUESTIONS: &str = include_str!("../../../fixtures/claude-code/ask-question.jsonl");
    let mut owner = Owner::new(&replay(QUESTIONS, &[]));
    owner.submit("Choose");
    owner.run_until(|t| t.request_id().is_some());
    let request = owner.thread.request_id().unwrap();
    let target = owner.thread.answer_target().unwrap();
    let call = owner.thread.record().session.requests()[0].call.clone();
    let file =
        AnswerFile::new(0, "tab \"width\".txt".into(), Media::File, b"four".to_vec()).unwrap();
    let staged = target.stage(std::slice::from_ref(&file)).unwrap();
    let reply = Reply::WithFiles {
        choices: vec![vec![]],
        batch: staged.batch(),
    };
    owner
        .thread
        .answer(&owner.catalog, &request, reply.clone())
        .unwrap();
    assert!(
        owner
            .thread
            .answer(&owner.catalog, &request, reply.clone())
            .is_err()
    );
    drop(staged);
    owner.carry_out();
    owner.run_until(|thread| !thread.busy());
    let Command::Answer {
        decision: Decision::Allow { input },
        ..
    } = owner.received().pop().unwrap()
    else {
        panic!("no answer")
    };
    let text = input["answers"]["Do you prefer tabs or spaces?"]
        .as_str()
        .unwrap();
    let path = text
        .strip_prefix(r#"Attached file "tab \"width\".txt": "#)
        .unwrap();
    let path = serde_json::from_str::<std::path::PathBuf>(path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"four");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    let folder = fs::metadata(path.parent().unwrap()).unwrap();
    assert_eq!(folder.permissions().mode() & 0o077, 0);
    assert!(owner.thread.queue().is_empty());
    owner.thread.receive(
        &owner.catalog,
        [Update::Event(Event::ToolFinished {
            call,
            output: format!("Your questions have been answered: {text}. Continue."),
            is_error: false,
        })],
    );
    owner.carry_out();
    owner.restart();
    owner.open();
    assert_eq!(fs::read(&path).unwrap(), b"four");
    let history = &owner.thread.record().session.turns()[0].question_answers;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].files, [file.info]);
    let saved = serde_json::to_string(&owner.thread.record().session).unwrap();
    assert!(saved.contains("Your questions have been answered: Attached file. Continue."));
    assert!(!saved.contains(path.to_str().unwrap()));
    assert!(
        owner
            .thread
            .answer(&owner.catalog, &request, reply)
            .is_err()
    );
}

#[test]
fn acp_answers_validate_labels_before_sending_and_preserve_optional_fields() {
    let mut owner = Owner::new(
        r#"#!/bin/sh
set -eu
IFS= read -r init
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
IFS= read -r new
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}'
IFS= read -r prompt
echo '{"jsonrpc":"2.0","id":"ask","method":"elicitation/create","params":{"mode":"form","sessionId":"s","message":"Choose destinations","requestedSchema":{"type":"object","properties":{"cities":{"type":"array","items":{"anyOf":[{"const":"de","title":"Berlin, Germany"},{"const":"at","title":"Vienna"}]}},"note":{"type":"string"}},"required":["cities"]}}}'
IFS= read -r answer
printf '%s\n' "$answer" > received
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
"#,
    );
    let agent = LocalAgent::new(
        "Trip planner".into(),
        owner.dir.path().join("replay"),
        vec![],
        vec![],
    )
    .unwrap();
    let model = Model {
        provider: Provider::Acp,
        backend: Some(agent.id()),
        id: None,
    };
    owner.catalog.set_local_agents(vec![agent]);
    owner.thread.set_model(&owner.catalog, model);
    owner.submit("Plan a trip");
    owner.run_until(|thread| thread.request_id().is_some());
    let request = owner.thread.request_id().unwrap();
    for choices in [vec![], vec![vec!["de".into()], vec!["note".into()]]] {
        assert_eq!(
            owner
                .thread
                .answer(&owner.catalog, &request, Reply::Allow { choices }),
            Err(Refusal::Unanswered)
        );
        assert_eq!(owner.thread.request_id().as_ref(), Some(&request));
    }
    let choices = vec![vec!["Berlin, Germany".into(), "Vienna".into()]];
    owner
        .thread
        .answer(&owner.catalog, &request, Reply::Allow { choices })
        .unwrap();
    owner.carry_out();
    owner.run_until(|thread| !thread.busy());
    let received = fs::read(owner.dir.path().join("received")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&received).unwrap(),
        serde_json::json!({"jsonrpc":"2.0","id":"ask","result":{
            "action":"accept","content":{"cities":["de","at"]}
        }})
    );
}

#[test]
fn stop_interrupts_the_reply() {
    let interrupt = include_str!("../../../fixtures/claude-code/permission-interrupt.jsonl");
    let mut owner = Owner::new(&replay(interrupt, &[]));
    assert_eq!(owner.thread.stop(), Err(Refusal::Idle));
    owner.submit("Create hello.txt");
    owner.run_until(|thread| thread.request_id().is_some());
    owner.thread.stop().unwrap();
    owner.carry_out();
    assert_eq!(owner.thread.stop(), Err(Refusal::Stopping));
    owner.run_until(|thread| !thread.busy());
    assert_eq!(owner.received().pop(), Some(Command::Interrupt));
    assert_eq!(owner.thread.state(), State::Stopped);
}

const HELPERS: &str = include_str!("../../../fixtures/claude-code/background-agents.jsonl");
const BUILD: &str = include_str!("../../../fixtures/claude-code/background-command.jsonl");

/// The agent has the prompt.
fn replying(thread: &Thread) -> bool {
    thread.record().session.turn_open()
}

fn turns(thread: &Thread) -> usize {
    thread.record().session.turns().len()
}

#[test]
fn stop_ends_a_turn_that_the_agent_started_itself() {
    let own = include_str!("../../../fixtures/claude-code/background-interrupt.jsonl");
    let mut owner = Owner::new(&replay(own, &[]));
    owner.submit("Run the build in the background.");
    owner.run_until(|thread| turns(thread) == 2 && thread.busy());
    assert_eq!(owner.thread.state(), State::Running);
    owner.thread.stop().unwrap();
    owner.run_until(|thread| !thread.busy());
    assert_eq!(owner.received().pop(), Some(Command::Interrupt));
    assert_eq!(owner.thread.state(), State::Stopped);
}

#[test]
fn a_subagent_that_asks_gets_its_answer_after_the_reply_is_over() {
    // The first helper ends once the user has written another prompt.
    let mut owner = Owner::new(&replay(HELPERS, &[(r#""status":"completed""#, "release")]));
    owner.submit("Ask two helpers.");
    owner.run_until(|thread| turns(thread) == 1 && !thread.busy());
    assert_eq!(owner.thread.state(), State::Waiting);
    let summary = owner.thread.summary();
    assert!(summary.needs_attention && summary.at_work && !summary.busy);
    // A queue isn't held up by it.
    assert!(!owner.thread.can_queue());

    fs::write(owner.dir.path().join("release"), "").unwrap();
    owner.run_until(|thread| turns(thread) == 2 && !thread.busy());
    let request = owner.thread.request_id().expect("it still asks");
    let allow = Reply::Allow {
        choices: Vec::new(),
    };
    owner
        .thread
        .answer(&owner.catalog, &request, allow)
        .unwrap();
    owner.carry_out();
    owner.run_until(|thread| turns(thread) == 3 && !thread.busy());
    assert_eq!(owner.thread.state(), State::Done);
    assert!(matches!(
        owner.received().pop(),
        Some(Command::Answer { .. })
    ));
}

#[test]
fn a_thread_is_not_done_while_its_agent_still_runs_something() {
    let mut owner = Owner::new(&replay(BUILD, &[(r#""status":"completed""#, "release")]));
    owner.submit("Run the build in the background.");
    owner.run_until(|thread| turns(thread) == 1 && !thread.busy());
    assert_eq!(owner.thread.state(), State::Background);
    let agent = owner.thread.agent().expect("it runs");
    // Each of these would end the agent, and the build with it.
    assert_eq!(owner.thread.toggle_settled(), Err(Refusal::Busy));
    assert!(!owner.thread.settle_if_idle(u64::MAX, false));
    owner.thread.set_effort("low".into());
    let refused = owner.thread.submit(&owner.catalog, "And now?");
    assert!(matches!(refused, Err(Refusal::Failed(why)) if why.contains("in the background")));
    assert_eq!(owner.thread.agent(), Some(agent));
    owner.carry_out();

    fs::write(owner.dir.path().join("release"), "").unwrap();
    owner.run_until(|thread| turns(thread) == 2 && !thread.busy());
    assert_eq!(owner.thread.state(), State::Done);
    owner.thread.toggle_settled().unwrap();
}

/// The list puts a thread that is at work in another place than one that failed.
#[test]
fn the_end_of_background_work_is_news_also_after_a_failed_reply() {
    let mut owner = Owner::new("#!/bin/sh\n");
    let task = serde_json::json!([{ "id": "t", "description": "Build" }]);
    let tasks: Vec<Task> = serde_json::from_value(task).unwrap();
    let started = [
        Event::Sent(Command::Prompt("Build it".into())),
        Event::Background { tasks },
        Event::TurnFinished {
            outcome: Outcome::Failed { errors: Vec::new() },
        },
    ];
    let _ = owner
        .thread
        .receive(&owner.catalog, started.map(Update::Event));
    owner.carry_out();
    let summary = owner.thread.summary();
    assert!(summary.at_work && summary.state == State::Failed);
    let ended = Event::Background { tasks: Vec::new() };
    let _ = owner.thread.receive(&owner.catalog, [Update::Event(ended)]);
    assert!(!owner.thread.at_work());
    let effects = owner.thread.take_effects();
    assert!(effects.iter().any(|e| matches!(e, Effect::Changed)));
}

#[test]
fn a_prompt_goes_out_while_something_runs_in_the_background() {
    let script = replay(BUILD, &[(r#""status":"completed""#, "release")]);
    // It takes the second prompt first.
    let wait = common::hold("release");
    let read = "IFS= read -r line\nprintf '%s\\n' \"$line\" >> received";
    let script = script.replacen(&wait, &format!("{read}\n{wait}"), 1);
    let mut owner = Owner::new(&script);
    owner.submit("Run the build in the background.");
    owner.run_until(|thread| turns(thread) == 1 && !thread.busy());
    // Claude Code takes a project's instructions as it starts, and a new one would
    // end what runs.
    assert!(owner.thread.set_instructions(Some(true)));
    let refused = owner.thread.submit(&owner.catalog, "And now?");
    assert!(matches!(refused, Err(Refusal::Failed(why)) if why.contains("instructions or skills")));
    owner.carry_out();
    assert!(owner.thread.set_instructions(None));
    owner.submit("And now?");
    owner.run_until(|thread| turns(thread) == 2);
    // The thread sees its second turn when it writes to the pipe. The
    // replay logs that prompt before it acknowledges the finished build.
    fs::write(owner.dir.path().join("release"), "").unwrap();
    owner.run_until(|thread| !thread.at_work());
    assert!(matches!(
        owner.received().as_slice(),
        [Command::Prompt(_), Command::Prompt(text)] if text == "And now?"
    ));
}

#[test]
fn a_reply_that_was_cut_off_says_why_after_a_restart_and_beside_an_open_tool() {
    let mut owner = Owner::new("#!/bin/sh\nread -r prompt\nexit 3\n");
    owner.submit("What is a git worktree?");
    owner.run_until(|thread| !thread.busy());
    let says_why = |owner: &Owner| {
        assert_eq!(owner.thread.state(), State::CutOff);
        let turns = owner.thread.record().session.turns();
        let reason = turns[0].reason.as_deref().unwrap();
        assert!(reason.contains("with code 3"), "{reason}");
    };
    says_why(&owner);
    owner.thread.open_folder().unwrap();
    let _ = owner.thread.take_effects();
    says_why(&owner);
    owner.restart();
    assert_eq!(owner.thread.state(), State::CutOff);
    owner.open();
    says_why(&owner);
}

#[test]
fn shutdown_during_a_reply_keeps_what_the_agent_said() {
    // The CLI says all but the result, then exits. The owner reads only the start.
    let lines: Vec<_> = TEXT
        .lines()
        .filter(|line| !line.contains(r#""type": "result""#))
        .collect();
    let mut owner = Owner::new(&replay(&lines.join("\n"), &[]));
    owner.submit("What is a git worktree?");
    owner.run_until(|thread| !thread.record().session.turns().is_empty());
    assert_eq!(owner.reply(), "");
    let (_, updates) = owner.agent.clone().unwrap();
    // Closed once everything the CLI said is queued.
    while !updates.is_closed() {
        std::thread::yield_now();
    }
    owner.thread.shutdown();
    let said = owner.reply();
    assert!(said.contains("worktree"), "{said:?}");
    owner.worker.finish();
    let saved = History::new(owner.dir.path().join("support"))
        .load(owner.dir.path())
        .unwrap();
    assert_eq!(reply(&saved[0]), said);
    assert!(!matches!(
        saved[0].session.turns()[0].state,
        TurnState::Finished(Outcome::Completed)
    ));
}

#[test]
fn portable_provider_switch_forwards_prior_turns_to_acp_and_preserves_the_prompt() {
    for enabled in [false, true] {
        let mut owner = Owner::new(&replay(TEXT, &[]));
        owner.submit("Original request");
        owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
        assert!(!owner.thread.shares_history());
        if enabled {
            owner.thread.set_history(0, true).unwrap();
            owner.carry_out();
        }
        let previous = owner.reply();
        assert!(!previous.is_empty());
        let executable = owner.dir.path().join("acp");
        globe_testing::script(
            &executable,
            r#"#!/bin/sh
set -eu
IFS= read -r init
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
IFS= read -r new
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"new"}}'
IFS= read -r prompt
printf '%s\n' "$prompt" > prompt
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
"#,
        );
        let agent = LocalAgent::new("Other".into(), executable, vec![], vec![]).unwrap();
        let model = Model {
            provider: Provider::Acp,
            backend: Some(agent.id()),
            id: None,
        };
        owner.catalog.set_local_agents(vec![agent]);
        owner.thread.set_model(&owner.catalog, model);
        owner.submit("New request");
        owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
        let wire: serde_json::Value =
            serde_json::from_slice(&fs::read(owner.dir.path().join("prompt")).unwrap()).unwrap();
        let sent = wire["params"]["prompt"][0]["text"].as_str().unwrap();
        if enabled {
            assert!(sent.contains("Original request") && sent.contains("Claude"));
        } else {
            assert!(!sent.contains("Original request"));
            assert!(!sent.contains(&previous));
        }
        assert!(sent.ends_with("New request"));
        assert_eq!(owner.sent, ["Original request", "New request"]);
    }
}

#[test]
fn portable_recovery_checks_the_live_window_and_waits_for_background_work() {
    let mut owner = Owner::new(&common::on_prompt(TEXT, "echo \"$@\" >> launches"));
    owner.submit("First instruction");
    owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
    owner.thread.set_history(0, true).unwrap();
    owner.carry_out();
    let model = owner.thread.record().session.info().unwrap().model.clone();
    let tasks =
        serde_json::from_value(serde_json::json!([{"id":"job","description":"Build"}])).unwrap();
    let _ = owner.thread.receive(
        &owner.catalog,
        [
            Update::Event(Event::ContextUsed {
                model,
                used: 31_990,
                window: Some(32_000),
            }),
            Update::Event(Event::Background { tasks }),
        ],
    );
    let message = "Keep changes from the build.";
    owner.thread.keep_draft(message);
    let refused = owner.thread.submit(&owner.catalog, message);
    assert!(matches!(refused, Err(Refusal::Failed(why)) if why.contains("background")));
    assert!(owner.thread.at_work());
    let _ = owner.thread.receive(
        &owner.catalog,
        [Update::Event(Event::Background { tasks: Vec::new() })],
    );
    let huge = "界".repeat(12_000);
    owner.thread.keep_draft(huge.clone());
    let refused = owner.thread.submit(&owner.catalog, huge.clone());
    assert!(matches!(refused, Err(Refusal::Failed(why)) if why.contains("larger")));
    assert_eq!(owner.thread.record().draft, huge);
    owner.thread.keep_draft(message);
    owner.submit(message);
    owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
    let launch = fs::read_to_string(owner.dir.path().join("launches")).unwrap();
    assert_eq!(launch.lines().count(), 2);
    assert!(!launch.contains("--resume"));
    let wire = owner.received();
    let Command::Prompt(recovered) = &wire[1] else {
        panic!()
    };
    assert!(recovered.contains("First instruction"));
    assert!(recovered.ends_with(message));
    assert_eq!(owner.sent, ["First instruction", message]);
}

#[test]
fn portable_restart_sends_history_once_without_storing_it_as_the_new_request() {
    let mut owner = Owner::new(&replay(TEXT, &[]));
    owner.submit("Keep the old interface.");
    owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
    owner.thread.set_history(0, true).unwrap();
    owner.carry_out();
    let previous = owner.reply();
    owner.thread.start_fresh(0).unwrap();
    owner.thread.keep_draft("Separate unsent draft");
    owner.submit("What changed?");
    owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
    owner.submit("Continue.");
    owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
    let wire = owner.received();
    let Command::Prompt(switched) = &wire[1] else {
        panic!()
    };
    assert!(switched.contains("Keep the old interface."));
    assert!(switched.contains(&previous));
    assert!(!switched.contains("Separate unsent draft"));
    assert!(switched.ends_with("What changed?"));
    assert_eq!(wire[2], Command::Prompt("Continue.".into()));
    assert_eq!(
        owner.sent,
        ["Keep the old interface.", "What changed?", "Continue."]
    );
    owner.restart();
    owner.open();
    assert_eq!(
        owner.thread.record().session.turns()[1].prompt.as_deref(),
        Some("What changed?")
    );
}

#[test]
fn a_session_that_cannot_be_resumed_asks_for_a_fresh_start() {
    let mut owner = Owner::new(&replay(TEXT, &[]));
    owner.submit("first");
    owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
    let gone = include_str!("../../../fixtures/claude-code/resume-missing.jsonl");
    let program = owner.dir.path().join("gone");
    globe_testing::script(&program, &(replay(gone, &[]) + "exit 1\n"));
    owner.thread.use_program(program);
    owner.submit("again");
    owner.run_until(|thread| !thread.busy() && thread.agent().is_none());
    assert!(owner.thread.session_lost());
    assert!(owner.thread.error().unwrap().contains("can't resume"));
    let index = *owner.thread.record().sources.last_key_value().unwrap().0;
    owner.thread.start_fresh(index).unwrap();
    assert!(!owner.thread.session_lost() && owner.thread.error().is_none());
    assert_eq!(owner.thread.record().resume(&Model::default()), None);
}

#[test]
fn a_thread_that_waited_when_globe_closed_says_so_and_is_never_settled_alone() {
    let ask = include_str!("../../../fixtures/claude-code/permission-allow.jsonl");
    let mut owner = Owner::new(&replay(ask, &[]));
    owner.submit("Create hello.txt");
    owner.run_until(|thread| thread.request_id().is_some());
    let note = |owner: &Owner| owner.thread.summary().note.unwrap_or_default().into_owned();
    let asked = "Create hello.txt containing only \"hi\" and verify it?";
    assert_eq!(note(&owner), asked);
    // Two starts, because the first one reads what the second one saved.
    for _ in 0..2 {
        owner.restart();
        assert_eq!(owner.thread.state(), State::CutOff);
        assert_eq!(note(&owner), "Closed before you answered.");
        assert!(!owner.thread.settle_if_idle(u64::MAX, false));
        owner.open();
    }
    assert!(owner.thread.mark_read());
    owner.carry_out();
    assert!(!owner.thread.settle_if_idle(u64::MAX, false));
}

#[test]
fn a_reply_nobody_read_stays_unread_after_a_restart() {
    let mut owner = Owner::new(&replay(TEXT, &[]));
    owner.submit("What is a git worktree?");
    owner.run_until(|thread| !thread.busy());
    owner.restart();
    assert!(owner.thread.summary().unread);
    assert!(!owner.thread.settle_if_idle(u64::MAX, false));
    assert!(owner.thread.mark_read());
    owner.carry_out();
    owner.restart();
    assert!(!owner.thread.summary().unread);
    assert!(owner.thread.settle_if_idle(u64::MAX, false));
}

#[test]
fn a_reply_that_a_crash_cut_off_is_unread() {
    let mut owner = Owner::new(&replay(TEXT, &[RESULT]));
    owner.submit("What is a git worktree?");
    owner.run_until(|thread| !thread.record().session.turns().is_empty());
    owner.thread.save();
    owner.carry_out();
    // Another start reads what is there, and nobody shut this one down.
    let disk = History::new(owner.dir.path().join("support"));
    let record = disk.list(owner.dir.path()).unwrap().records.remove(0);
    let thread = Thread::new(record, None, Model::default());
    assert_eq!(thread.state(), State::CutOff);
    assert!(thread.summary().unread);
}

#[test]
fn a_list_can_tell_what_a_thread_is_doing_and_what_was_left_in_it() {
    let mut owner = Owner::new(&replay(TEXT, &[RESULT]));
    owner.submit("What is a git worktree?");
    owner.run_until(|thread| !thread.record().session.turns().is_empty());
    assert_eq!(owner.thread.summary().note.as_deref(), Some("Thinking"));
    owner
        .thread
        .enqueue(&owner.catalog, "And a branch?")
        .unwrap();
    owner.carry_out();
    owner.thread.keep_draft("also the footer");
    owner.restart();
    let summary = owner.thread.summary();
    assert!(summary.unsent && !summary.drafted);
    assert_eq!(summary.queued, 1);
}

#[test]
fn a_new_choice_about_the_users_setup_counts_from_the_next_prompt() {
    let talks = replay(TEXT, &[]).replacen("set -eu\n", "set -eu\necho \"$@\" >> args\n", 1);
    let mut owner = Owner::new(&talks);
    let safe = |owner: &Owner| -> Vec<bool> {
        let args = fs::read_to_string(owner.dir.path().join("args")).unwrap();
        args.lines()
            .map(|line| line.contains("--safe-mode"))
            .collect()
    };
    owner.submit("one");
    owner.run_until(|thread| !thread.busy());
    assert_eq!(safe(&owner), [true]);
    owner.catalog.set_own(Own::Skills);
    owner.submit("two");
    owner.run_until(|thread| !thread.busy());
    assert_eq!(safe(&owner), [true, false]);
}

/// Hooks run without a question, so what was written without them waits.
#[test]
fn a_queued_prompt_does_not_go_out_with_more_of_the_users_setup() {
    let mut owner = Owner::new(&replay(TEXT, &[RESULT]));
    owner.submit("one");
    owner.run_until(|thread| !thread.record().session.turns().is_empty());
    owner.thread.enqueue(&owner.catalog, "two").unwrap();
    owner.catalog.set_own(Own::All);
    assert!(!owner.thread.next_matches(&owner.catalog));
    fs::write(owner.dir.path().join("release"), "").unwrap();
    owner.run_until(|thread| !thread.busy());
    assert_eq!(turns(&owner.thread), 1);
    assert!(owner.thread.queue().paused());
    owner.catalog.set_own(Own::Nothing);
    assert!(owner.thread.can_resume(&owner.catalog));
}

/// The summary was for a session that another provider never had.
#[test]
fn a_handoff_tells_what_was_said_before_a_summary() {
    let mut record = Record::new("/a".into());
    for (block, (prompt, reply)) in [("Which flour?", "Rye"), ("/compact", "A summary")]
        .into_iter()
        .enumerate()
    {
        let events = [
            Event::Sent(Command::Prompt(prompt.into())),
            Event::BlockCompleted {
                block: serde_json::from_value(block.into()).unwrap(),
                content: BlockContent::Text(reply.into()),
                aborted: false,
            },
            Event::TurnFinished {
                outcome: Outcome::Completed,
            },
        ];
        for event in events {
            record.session.apply(event);
        }
        let source = Source {
            model: Model::default(),
            resolved: "claude-opus-5-6".into(),
            ..Source::default()
        };
        record.sources.insert(block, source);
    }
    let told = Thread::new(record, None, Model::default())
        .handoff()
        .unwrap();
    assert!(told.contains("Which flour?") && told.contains("Rye"));
    assert!(!told.contains("compact"), "{told}");
}

/// Declines the first plan with a remark, agrees to the second, and allows the
/// command that the work begins with.
#[test]
fn a_plan_is_changed_until_the_user_agrees_and_then_the_work_begins() {
    const PLAN: &str = include_str!("../../../fixtures/claude-code/plan.jsonl");
    let mut script = replay(PLAN, &[]).replacen("set -eu\n", "set -eu\necho \"$@\" > args\n", 1);
    // It takes the prompt that waited, and works on it until the test is over.
    script.push_str("IFS= read -r line\nprintf '%s\\n' \"$line\" > next\nread -r line || :\n");
    let mut owner = Owner::new(&script);
    owner.thread.record_mut().permissions = Permissions::Plan;
    owner.submit("Date the notes. Show me a plan first.");
    let plan = |thread: &Thread| -> Option<String> {
        let ask = &thread.record().session.requests().first()?.ask;
        ask.plan().map(str::to_owned)
    };
    owner.run_until(|thread| thread.request_id().is_some());
    let args = fs::read_to_string(owner.dir.path().join("args")).unwrap();
    assert!(args.contains("--permission-mode plan"), "{args}");
    assert!(plan(&owner.thread).unwrap().contains("1. Write the date."));
    let note = owner.thread.summary().note.unwrap().into_owned();
    assert_eq!(note, "Has a plan for you");
    let agent = owner.thread.agent();
    // Written while it plans, for when the work is done.
    owner.thread.enqueue(&owner.catalog, "Then commit").unwrap();

    let first = owner.thread.request_id().unwrap();
    let reason = Some("Ask first which file to change.".into());
    let answer = Reply::Deny { reason };
    owner.thread.answer(&owner.catalog, &first, answer).unwrap();
    owner.carry_out();
    owner.run_until(|thread| thread.request_id().is_some_and(|id| id != first));
    assert_eq!(owner.thread.record().permissions, Permissions::Plan);
    assert!(plan(&owner.thread).unwrap().contains("1. Ask which file."));

    let allow = |owner: &mut Owner| {
        let id = owner.thread.request_id().unwrap();
        let choices = Vec::new();
        let answer = Reply::Allow { choices };
        owner.thread.answer(&owner.catalog, &id, answer).unwrap();
        owner.carry_out();
        id
    };
    let second = allow(&mut owner);
    owner.run_until(|thread| thread.request_id().is_some_and(|id| id != second));
    // The same agent begins, and asks as on Manual.
    assert_eq!(owner.thread.record().permissions, Permissions::Manual);
    assert_eq!(owner.thread.agent(), agent);
    assert_eq!(plan(&owner.thread), None);
    allow(&mut owner);
    // What waited goes on by itself, to the same agent.
    owner.run_until(|thread| thread.queue().is_empty() || thread.queue().paused());
    assert!(!owner.thread.queue().paused());
    assert_eq!(owner.thread.agent(), agent);
    let next = owner.dir.path().join("next");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !fs::read_to_string(&next).is_ok_and(|text| text.contains("Then commit")) {
        assert!(Instant::now() < deadline, "the prompt never went out");
        thread::sleep(Duration::from_millis(5));
    }
}

/// An agent on Manual can plan by itself. The user has meanwhile chosen Plan first
/// for what comes next, and gets that plan too.
#[test]
fn a_plan_the_agent_made_by_itself_changes_no_choice() {
    const PLAN: &str = include_str!("../../../fixtures/claude-code/plan.jsonl");
    let mut owner = Owner::new(&replay(PLAN, &[]));
    owner.submit("Date the notes. Show me a plan first.");
    owner.run_until(|thread| thread.request_id().is_some());
    owner.thread.record_mut().permissions = Permissions::Plan;
    let id = owner.thread.request_id().unwrap();
    let choices = Vec::new();
    let answer = Reply::Allow { choices };
    owner.thread.answer(&owner.catalog, &id, answer).unwrap();
    owner.carry_out();
    owner.run_until(|thread| thread.request_id().is_none_or(|next| next != id));
    assert_eq!(owner.thread.record().permissions, Permissions::Plan);
}

#[test]
fn no_thread_on_codex_says_that_it_plans_first() {
    let codex = || Model {
        provider: Provider::Codex,
        ..Model::default()
    };
    let mut record = Record::new("/a".into());
    record.permissions = Permissions::Plan;
    let on = |thread: &Thread| thread.record().permissions;
    let opened = Thread::new(record.clone(), None, codex());
    assert_eq!(on(&opened), Permissions::Manual);
    let mut thread = Thread::new(record.clone(), None, Model::default());
    assert_eq!(on(&thread), Permissions::Plan);
    assert!(thread.set_default(codex()));
    assert_eq!(on(&thread), Permissions::Manual);
    // One with a model of its own keeps to that.
    record.model = Some(Model::default());
    let mut thread = Thread::new(record, None, Model::default());
    assert!(thread.set_default(codex()));
    assert_eq!(on(&thread), Permissions::Plan);
}
