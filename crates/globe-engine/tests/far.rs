//! Threads of another computer in a window: two engines in one process, with
//! the real protocol between them.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

#[path = "../../globe-remote/tests/common/mod.rs"]
mod computer;
#[path = "far/road.rs"]
mod road;

use computer::{ALLOW, Computer, DENY, INTERRUPT, Keys, QUESTION, TEXT, finish, replay};
use globe_core::{
    runtime::Permissions,
    session::{BlockState, ItemContent, Outcome, TurnState},
};
use globe_engine::{
    engine::{Auth, Engine, Far, Feed, Look, Notice, Reach, ThreadHandle, Why},
    history::Record,
    models::Model,
    thread::{Action, Done, Refusal, Reply, State, denial},
};
use road::{Cut, End, Road, Window, hello, key, listed, puppet, until, within};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

/// A window on this Mac and the computer it opens.
struct Pair {
    window: Window,
    computer: Computer,
    road: Road,
    auth: Auth,
    here: tempfile::TempDir,
}

impl Pair {
    fn new(script: &str) -> Self {
        Self::with(script, |_| ())
    }

    /// `prepare` changes the computer before the window sees it.
    fn with(script: &str, prepare: impl FnOnce(&Computer)) -> Self {
        let computer = Computer::new(script);
        prepare(&computer);
        let (
            phone,
            Keys {
                device,
                key: secret,
            },
        ) = computer.pair();
        let host = phone.hello["host"]["id"].as_str().unwrap();
        let auth = key(host, &device, &secret);
        let road = Road::to(computer.listener().port());
        let here = tempfile::tempdir().unwrap();
        let dials = road.clone();
        let window = Window::open(here.path(), auth.clone(), move || dials.dial());
        window.connected();
        Self {
            window,
            computer,
            road,
            auth,
            here,
        }
    }

    /// Closes the window and opens another one on the same files.
    fn reopen(&mut self) {
        self.window.engine.shutdown();
        let dials = self.road.clone();
        self.window = Window::open(self.here.path(), self.auth.clone(), move || dials.dial());
    }

    /// A new thread here, not sent yet.
    fn new_thread(&self) -> ThreadHandle {
        let space = self.window.engine.spaces()[0].clone();
        self.window
            .engine
            .adopt(Record::new(space.root), space.model)
    }

    /// A thread whose first prompt went out from here.
    fn started(&self, text: &str) -> (ThreadHandle, Look) {
        let thread = self.new_thread();
        let look = thread.look();
        assert_eq!(thread.desk(Action::Submit(text.into())), Ok(Done::Yes));
        assert_eq!(thread.state(), State::Preparing("Sending…"));
        until(&thread, "started", |t| {
            t.preparing().is_none() && t.read(|t| t.current())
        });
        assert_eq!(thread.error(), None);
        (thread, look)
    }

    fn there(&self) -> ThreadHandle {
        let threads = self.computer.engine.watch_threads().threads;
        assert_eq!(threads.len(), 1);
        self.computer.engine.thread(&threads[0].id).unwrap()
    }

    fn restart_computer(&mut self) {
        self.computer.restart();
        self.road.lead_to(self.computer.listener().port());
        self.window.engine.retry();
    }
}

type Shown = Vec<(Option<String>, TurnState, Vec<(BlockState, String)>)>;

/// What a chat draws of a thread's turns.
fn shown(thread: &ThreadHandle) -> Shown {
    thread.read(|thread| {
        let turns = thread.record().session.turns().iter();
        turns
            .map(|turn| {
                let items = turn.items.iter().map(|item| {
                    let text = match &item.content {
                        ItemContent::Text(text) | ItemContent::Thinking(text) => text.clone(),
                        ItemContent::ToolCall(call) => {
                            format!("{}: {:?}", call.name, call.result)
                        }
                    };
                    (item.state, text)
                });
                (turn.prompt.clone(), turn.state.clone(), items.collect())
            })
            .collect()
    })
}

fn text(thread: &ThreadHandle) -> String {
    let turns = shown(thread);
    let items = turns.into_iter().flat_map(|(_, _, items)| items);
    items.map(|(_, text)| text).collect()
}

fn finished(thread: &ThreadHandle, turns: usize) -> bool {
    let shown = shown(thread);
    shown.len() == turns
        && !thread.busy()
        && shown
            .iter()
            .all(|(_, state, _)| matches!(state, TurnState::Finished(_)))
}

fn sent(thread: &ThreadHandle) -> Vec<String> {
    let notices = thread.take_news().notices.into_iter();
    notices
        .filter_map(|notice| match notice {
            Notice::Sent(text) => Some(text),
            _ => None,
        })
        .collect()
}

// Two engines

#[test]
fn a_reply_streams_here_and_reads_the_same() {
    let pair = Pair::new(&replay(TEXT, &[(" second (", "go")]));
    let (thread, _look) = pair.started("What is a git worktree?");
    assert_eq!(sent(&thread), ["What is a git worktree?"]);
    until(&thread, "half there", |t| text(t).contains("lets you"));
    assert_eq!(thread.state(), State::Running);
    assert!(thread.busy());
    pair.computer.release("go");
    until(&thread, "finished", |t| finished(t, 1));
    let there = pair.there();
    finish(&there);
    assert_eq!(shown(&thread), shown(&there));
    assert_eq!(thread.state(), State::Done);
    let summary = |t: &ThreadHandle| t.read(|t| t.summary().into_owned());
    pair.window.until("titled", |_| {
        summary(&thread).title == summary(&there).title
    });
    // Its own space and nobody else's.
    let listed = pair.window.engine.watch_threads().threads;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].space, pair.window.engine.spaces()[0].id());
}

#[test]
fn a_thread_is_only_watched_while_somebody_looks() {
    let pair = Pair::new(&replay(TEXT, &[]));
    let there = pair.computer.thread();
    there
        .desk(Action::Submit("What is a git worktree?".into()))
        .unwrap();
    finish(&there);
    let thread = pair.window.only_thread();
    pair.window
        .until("done", |_| thread.read(|t| t.state()) == State::Done);
    assert!(shown(&thread).is_empty() && !thread.read(|t| t.current()));
    // It has turns, though none are here, so it is no new thread.
    assert!(!thread.read(|t| t.vacant() || t.can_set_permissions()));
    let look = thread.look();
    until(&thread, "current", |t| t.read(|t| t.current()));
    assert_eq!(shown(&thread), shown(&there));
    drop(look);
    until(&thread, "let go", |t| !t.read(|t| t.current()));
    assert_eq!(shown(&thread), shown(&there), "the copy stays");
}

#[test]
fn a_permission_is_allowed_or_denied_from_here() {
    let pair = Pair::new(&replay(ALLOW, &[]));
    let (thread, _look) = pair.started("Create a file");
    until(&thread, "waiting", |t| t.request_id().is_some());
    assert_eq!(thread.state(), State::Waiting);
    assert!(thread.read(|t| t.summary().needs_attention));
    let there = pair.there();
    let asks = |t: &ThreadHandle| t.read(|t| t.record().session.requests()[0].ask.clone());
    assert_eq!(asks(&thread), asks(&there), "the input is not exact");
    let request = thread.request_id().unwrap();
    let allow = |request| Action::Answer {
        request,
        reply: Reply::Allow { choices: vec![] },
    };
    assert_eq!(thread.desk(allow(request.clone())), Ok(Done::Yes));
    assert_eq!(
        thread.desk(allow(request.clone())),
        Err(Refusal::Answering),
        "twice"
    );
    until(&thread, "finished", |t| finished(t, 1));
    assert_eq!(thread.desk(allow(request)), Err(Refusal::NotOpen));
    assert!(pair.computer.received().contains(r#""behavior":"allow""#));

    let pair = Pair::new(&replay(DENY, &[]));
    let (thread, _look) = pair.started("Create a file");
    until(&thread, "waiting", |t| t.request_id().is_some());
    let deny = Action::Answer {
        request: thread.request_id().unwrap(),
        reply: Reply::Deny {
            reason: Some("Use another name.".into()),
        },
    };
    assert_eq!(thread.desk(deny), Ok(Done::Yes));
    until(&thread, "finished", |t| finished(t, 1));
    let notices = thread.take_news().notices;
    let told = denial("Use another name.");
    assert!(
        notices
            .iter()
            .any(|n| matches!(n, Notice::Declined(message) if *message == told))
    );
    assert!(pair.computer.received().contains("Use another name."));
}

#[test]
fn a_question_is_answered_from_here() {
    let pair = Pair::new(&replay(QUESTION, &[]));
    let (thread, _look) = pair.started("Ask me something");
    until(&thread, "asked", |t| t.request_id().is_some());
    let answer = |choices: Vec<Vec<String>>| Action::Answer {
        request: thread.request_id().unwrap(),
        reply: Reply::Allow { choices },
    };
    assert_eq!(thread.desk(answer(vec![vec![]])), Err(Refusal::Unanswered));
    let label = "Tabs".to_owned();
    assert_eq!(
        thread.desk(answer(vec![vec![label.clone()]])),
        Ok(Done::Yes)
    );
    until(&thread, "finished", |t| finished(t, 1));
    let received = pair.computer.received();
    assert!(received.contains(&format!(r#":"{label}""#)), "{received}");
}

#[test]
fn a_reply_is_stopped_from_here() {
    let pair = Pair::new(&replay(INTERRUPT, &[]));
    let (thread, _look) = pair.started("Create a file");
    until(&thread, "waiting", |t| t.request_id().is_some());
    assert_eq!(thread.desk(Action::Stop), Ok(Done::Yes));
    assert_eq!(thread.state(), State::Stopping);
    until(&thread, "stopped", |t| finished(t, 1));
    assert_eq!(thread.state(), State::Stopped);
    assert_eq!(
        shown(&thread)[0].1,
        TurnState::Finished(Outcome::Interrupted)
    );
    assert_eq!(thread.desk(Action::Stop), Err(Refusal::Idle));
}

#[test]
fn a_prompt_waits_in_the_queue_there() {
    // The same recording twice, in one agent.
    let twice = replay(TEXT, &[(" second (", "go")]) + &replay(TEXT, &[])[18..];
    let pair = Pair::new(&twice);
    let (thread, _look) = pair.started("First.");
    until(&thread, "running", |t| text(t).contains("lets you"));
    thread.take_news();
    assert!(thread.can_queue());
    assert_eq!(
        thread.desk(Action::Submit("Next.".into())),
        Err(Refusal::Busy)
    );
    assert_eq!(thread.desk(Action::Enqueue("Next.".into())), Ok(Done::Yes));
    assert_eq!(
        thread.desk(Action::Enqueue("Another.".into())),
        Err(Refusal::Sending)
    );
    until(&thread, "queued", |t| t.queue().preview() == Some("Next."));
    until(&thread, "heard", |t| {
        t.can_queue() && t.read(|t| t.state()) == State::Running
    });
    assert_eq!(sent(&thread), ["Next."]);
    pair.computer.release("go");
    until(&thread, "both ran", |t| {
        shown(t).len() == 2 && t.queue().is_empty()
    });
    assert_eq!(shown(&thread)[1].0.as_deref(), Some("Next."));
    assert_eq!(pair.computer.received().matches("Next.").count(), 1);
}

#[test]
fn two_hundred_turns_come_in_pages() {
    let pair = Pair::with(&replay(TEXT, &[]), |computer| {
        let mut record = Record::new(computer.project());
        for i in 1..=200 {
            let (question, answer) = (format!("Question {i}"), format!("Answer {i}"));
            record.session.import_exchange(question, answer);
        }
        computer.engine.adopt(record, Model::default());
    });
    let thread = pair.window.only_thread();
    let _look = thread.look();
    until(&thread, "current", |t| t.read(|t| t.current()));
    assert_eq!(shown(&thread).len(), 20);
    thread.take_news();
    let mut pages = 0;
    while thread.load_earlier() {
        let before = shown(&thread).len();
        until(&thread, "longer", |t| shown(t).len() > before);
        assert_eq!(thread.take_news().earlier, shown(&thread).len() - before);
        pages += 1;
    }
    assert_eq!(pages, 9);
    assert_eq!(shown(&thread), shown(&pair.there()));
    // It still follows, below all of them.
    assert_eq!(
        thread.desk(Action::Submit("One more".into())),
        Ok(Done::Yes)
    );
    until(&thread, "answered", |t| finished(t, 201));
    let last = shown(&thread).pop().unwrap();
    assert_eq!(last.0.as_deref(), Some("One more"));
}

#[test]
fn what_the_computer_shows_is_shown_here_too() {
    let pair = Pair::new(&replay(TEXT, &[]));
    let there = pair.computer.thread();
    there.desk(Action::Submit("Hello.".into())).unwrap();
    finish(&there);
    let thread = pair.window.only_thread();
    let summary = || thread.read(|t| t.summary().into_owned());
    there
        .desk(Action::Rename("Read about worktrees".into()))
        .unwrap();
    there.desk(Action::TogglePin).unwrap();
    pair.window.until("renamed", |_| {
        summary().title == "Read about worktrees" && summary().pinned
    });
    pair.window.until("unread", |_| summary().unread);
    assert_eq!(thread.desk(Action::MarkRead), Ok(Done::Yes));
    assert!(!summary().unread);
    assert_eq!(thread.desk(Action::MarkRead), Ok(Done::No));
    let watch = there.wake();
    while there.read(|t| t.summary().unread) {
        within(watch.recv()).expect("never read there").unwrap();
    }
    there.close();
    pair.window
        .until("gone", |engine| engine.thread(thread.id()).is_none());
}

#[test]
fn settings_chosen_here_go_with_the_next_prompt() {
    let text = TEXT.replace(
        r#""permissionMode": "default""#,
        r#""permissionMode": "auto""#,
    );
    let pair = Pair::new(&replay(&text, &[]));
    let thread = pair.new_thread();
    let auto = Action::SetPermissions(Permissions::Auto);
    assert_eq!(thread.desk(auto.clone()), Ok(Done::Yes));
    let _look = thread.look();
    thread.desk(Action::Submit("Hello.".into())).unwrap();
    until(&thread, "over", |t| finished(t, 1));
    assert_eq!(pair.there().record().permissions, Permissions::Auto);
    assert_eq!(thread.desk(auto), Err(Refusal::Sent));
    let opus = Model {
        id: Some("opus".into()),
        ..Model::default()
    };
    thread.desk(Action::SetModel(opus.clone())).unwrap();
    assert_eq!(thread.choice(), opus);
    // Nothing goes there yet.
    assert_eq!(pair.there().choice(), Model::default());
    thread.desk(Action::Submit("Again.".into())).unwrap();
    until(&thread, "sent", |t| t.preparing().is_none());
    assert_eq!(pair.there().choice(), opus, "{:?}", thread.error());
}
