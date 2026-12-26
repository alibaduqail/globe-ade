//! Threads of another computer in a window: two engines in one process, with
//! the real protocol between them.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

#[path = "../../globe-remote/tests/common/mod.rs"]
mod computer;
#[path = "far/road.rs"]
mod road;

use computer::{ALLOW, Computer, DENY, INTERRUPT, Keys, QUESTION, TEXT, finish, replay};
use globe_core::{
    runtime::{Permissions, Update},
    session::{BlockState, ItemContent, Outcome, TurnState},
};
use globe_engine::{
    engine::{Auth, Engine, Look, Notice, Reach, ThreadHandle, Why},
    history::Record,
    models::Model,
    thread::{Action, Done, Refusal, Reply, State},
};
use road::{Cut, End, Road, Window, hello, key, listed, puppet, until, within};
use serde_json::{Value, json};
use std::{
    fs,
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
        && thread.read(|t| t.current())
        && shown
            .iter()
            .all(|(_, state, _)| matches!(state, TurnState::Finished(_)))
}

fn sent(thread: &ThreadHandle) -> Vec<String> {
    let notices = thread.take_news().notices.into_iter();
    notices
        .filter_map(|notice| match notice {
            Notice::Sent(message) => Some(message.text),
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
    assert!(!thread.read(|t| t.vacant() || t.can_change_permissions()));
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
    let mut shown_at_host = asks(&there);
    let globe_core::session::Ask::Permission { why, .. } = &mut shown_at_host else {
        panic!("expected a permission request");
    };
    assert!(
        why.path.is_some(),
        "the fixture names what blocked the command"
    );
    // The protocol carries the exact tool input and leaves out local policy details.
    **why = Default::default();
    assert_eq!(asks(&thread), shown_at_host, "the remote request differs");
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
    let told = "The user declined this request and said:
Use another name.";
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
    until(&thread, "queued", |t| {
        t.queue()
            .previews()
            .next()
            .is_some_and(|(_, text, _)| text == "Next.")
    });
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
    let auto = Action::ChangePermissionsAtTheComputer(Permissions::Auto);
    assert_eq!(thread.desk(auto.clone()), Ok(Done::Yes));
    let _look = thread.look();
    thread.desk(Action::Submit("Hello.".into())).unwrap();
    until(&thread, "over", |t| finished(t, 1));
    assert_eq!(pair.there().record().permissions, Permissions::Auto);
    assert_eq!(thread.desk(auto), Err(Refusal::Elsewhere));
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

#[test]
fn a_thread_is_organized_from_here() {
    let pair = Pair::new(&replay(TEXT, &[]));
    let (thread, _look) = pair.started("Hello.");
    until(&thread, "finished", |t| finished(t, 1));
    let there = pair.there();
    let marks = |t: &ThreadHandle| t.read(|t| (t.summary().pinned, t.settled()));
    let act = |action: Action, wanted: (bool, bool)| {
        assert!(thread.allows(&action));
        assert_eq!(thread.desk(action), Ok(Done::Yes));
        until(&thread, "organized", |t| marks(t) == wanted);
        assert_eq!(marks(&there), wanted);
    };
    act(Action::TogglePin, (true, false));
    assert!(thread.read(|t| t.can_settle()));
    act(Action::ToggleSettled, (true, true));
    assert_eq!(thread.desk(Action::TogglePin), Err(Refusal::Settled));
    act(Action::ToggleSettled, (true, false));
    let title = |t: &ThreadHandle| t.read(|t| t.summary().title.to_string());
    let rename = |name: &str| thread.desk(Action::Rename(name.into()));
    assert_eq!(rename(" \n "), Err(Refusal::Empty));
    assert_eq!(rename(" Two\nlines "), Ok(Done::Yes));
    until(&thread, "renamed", |t| title(t) == "Two lines");
    assert_eq!(title(&there), "Two lines");
    // The buttons stay without a connection, and say why they do nothing.
    pair.road.close();
    until(&thread, "offline", |t| !t.read(|t| t.current()));
    assert!(thread.allows(&Action::TogglePin));
    let refused = thread.desk(Action::TogglePin);
    let why = "Studio can’t be reached. Nothing was changed.";
    assert_eq!(refused, Err(Refusal::Failed(why.into())));
}

#[test]
fn a_lost_session_is_left_from_here() {
    let pair = Pair::new(&replay(TEXT, &[]));
    let (thread, _look) = pair.started("Hello.");
    until(&thread, "finished", |t| finished(t, 1));
    assert_eq!(thread.desk(Action::StartFresh(0)), Err(Refusal::Outdated));
    pair.there()
        .feed([Update::Event(globe_core::session::Event::ResumeFailed)]);
    until(&thread, "lost", |t| t.read(|t| t.session_lost()));
    assert_eq!(thread.desk(Action::StartFresh(0)), Ok(Done::Yes));
    until(&thread, "fresh", |t| !t.read(|t| t.session_lost()));
    assert_eq!(thread.error(), None);
}

/// A thread with three prompts in a paused queue, all written there.
fn paused(pair: &Pair) -> (ThreadHandle, Look) {
    let (thread, look) = pair.started("First.");
    until(&thread, "running", |t| text(t).contains("lets you"));
    let there = pair.there();
    for next in ["One.", "Two.", "Three."] {
        there.desk(Action::Enqueue(next.into())).unwrap();
    }
    there.desk_with(|thread| thread.shutdown());
    until(&thread, "paused", |t| {
        t.queue().paused() && t.queue().len() == 3 && !t.busy()
    });
    thread.take_news();
    (thread, look)
}

fn waiting(thread: &ThreadHandle) -> Vec<String> {
    let queue = thread.queue();
    queue
        .prompts()
        .map(|(_, prompt)| prompt.text.clone())
        .collect()
}

#[test]
fn a_paused_queue_is_edited_and_resumed_from_here() {
    let pair = Pair::new(&replay(TEXT, &[(" second (", "go")]));
    let (thread, _look) = paused(&pair);
    let first = thread.queue().previews().next().unwrap().0;
    assert_eq!(thread.desk(Action::HoldQueued(Some(first))), Ok(Done::Yes));
    until(&thread, "given back", |t| {
        t.read(|t| t.record().draft == "One.") && t.queue().len() == 2
    });
    assert_eq!(thread.take_news().returned, ["One."]);
    // The button was drawn beside the one that is gone.
    let late = Action::RemoveQueued(first);
    assert_eq!(thread.desk(late), Ok(Done::No));
    let first = thread.queue().previews().next().unwrap().0;
    let remove = Action::RemoveQueued(first);
    assert_eq!(thread.desk(remove), Ok(Done::Yes));
    until(&thread, "removed", |t| t.queue().len() == 1);
    assert_eq!(waiting(&pair.there()), ["Three."]);
    pair.computer.release("go");
    assert_eq!(thread.desk(Action::ResumeQueue), Ok(Done::Yes));
    until(&thread, "finished", |t| finished(t, 2));
    assert_eq!(shown(&thread)[1].0.as_deref(), Some("Three."));
    assert_eq!(thread.error(), None);
}

/// Wherever the connection ends, the text is in the composer. It is in the
/// queue as well only if it was never taken out.
#[test]
fn a_prompt_taken_back_is_never_lost() {
    for (cut, stays) in [
        (Cut::Before("\"remove_queued\""), true),
        (Cut::After("\"remove_queued\""), false),
    ] {
        for closes in [false, true] {
            let mut pair = Pair::new(&replay(TEXT, &[(" second (", "go")]));
            let (thread, look) = paused(&pair);
            pair.road.cut_at(cut);
            let first = thread.queue().previews().next().unwrap().0;
            thread.desk(Action::HoldQueued(Some(first))).unwrap();
            pair.window.until("cut", |_| pair.road.was_cut());
            let draft = |t: &ThreadHandle| t.read(|t| t.record().draft.clone());
            if closes {
                drop((thread, look));
                pair.reopen();
                pair.window.connected();
                let thread = pair.window.only_thread();
                until(&thread, "given back", |t| draft(t) == "One.");
            } else {
                until(&thread, "given back", |t| draft(t) == "One.");
                assert_eq!(thread.take_news().returned, ["One."]);
                assert_eq!(thread.error().is_some(), stays);
            }
            let left = waiting(&pair.there());
            assert_eq!(left.contains(&"One.".into()), stays, "{cut:?} {closes}");
            // It ends once the file is saved.
            pair.window.engine.shutdown();
            let file = fs::read_to_string(pair.here.path().join("unsent.json")).unwrap();
            assert!(!file.contains("taken"), "{file}");
        }
    }
}

// A connection that ends

/// Waits for the result of what was sent, and sends it again if nobody can
/// tell, as a user would.
fn see_through(thread: &ThreadHandle, text: &str) {
    until(thread, "a result", |t| t.preparing().is_none());
    if thread.error().is_some() {
        assert!(sent(thread).is_empty(), "the composer lost it");
        until(thread, "read again", |t| t.read(|t| t.current()));
        assert_eq!(thread.desk(Action::Submit(text.into())), Ok(Done::Yes));
        until(thread, "a second result", |t| t.preparing().is_none());
    }
    assert_eq!(thread.error(), None);
    assert_eq!(sent(thread), [text]);
}

#[test]
fn a_new_thread_starts_once_wherever_the_connection_ends() {
    for cut in [
        Cut::Before("\"start_thread\""),
        Cut::After("\"start_thread\""),
        Cut::Unheard("\"thread_started\""),
        Cut::Heard("\"thread_started\""),
    ] {
        let pair = Pair::new(&replay(TEXT, &[]));
        let thread = pair.new_thread();
        let _look = thread.look();
        pair.road.cut_at(cut);
        thread.desk(Action::Submit("Only once.".into())).unwrap();
        see_through(&thread, "Only once.");
        assert!(pair.road.was_cut(), "{cut:?}");
        until(&thread, "finished", |t| finished(t, 1));
        assert_eq!(shown(&thread), shown(&pair.there()), "{cut:?}");
        let received = pair.computer.received();
        assert_eq!(received.matches("Only once.").count(), 1, "{cut:?}");
        assert_eq!(pair.window.only_thread().id(), thread.id(), "{cut:?}");
    }
}

#[test]
fn a_prompt_is_sent_once_wherever_the_connection_ends() {
    let twice = replay(TEXT, &[]) + &replay(TEXT, &[])[18..];
    for cut in [
        Cut::Before("\"send_prompt\""),
        Cut::After("\"send_prompt\""),
        Cut::Unheard("\"started\""),
        Cut::Heard("\"started\""),
    ] {
        let pair = Pair::new(&twice);
        let (thread, _look) = pair.started("First.");
        until(&thread, "finished", |t| finished(t, 1));
        thread.take_news();
        pair.road.cut_at(cut);
        thread.desk(Action::Submit("Only once.".into())).unwrap();
        // The question about it is lost as well.
        pair.window.until("cut", |_| pair.road.was_cut());
        pair.road.cut_at(Cut::Before("\"outcome\""));
        see_through(&thread, "Only once.");
        until(&thread, "finished", |t| finished(t, 2));
        let received = pair.computer.received();
        assert_eq!(received.matches("Only once.").count(), 1, "{cut:?}");
    }
}

#[test]
fn without_a_connection_the_copies_stay_and_say_so() {
    let pair = Pair::new(&replay(TEXT, &[]));
    let (thread, _look) = pair.started("Hello.");
    until(&thread, "finished", |t| finished(t, 1));
    thread.take_news();
    let before = shown(&thread);
    pair.road.close();
    until(&thread, "offline", |t| !t.read(|t| t.current()));
    assert_ne!(pair.window.engine.reach(), Some(Reach::Connected));
    assert_eq!(shown(&thread), before);
    assert!(!thread.load_earlier());
    let refused = thread.desk(Action::Submit("Are you there?".into()));
    let why = "Studio can’t be reached. Nothing was sent.";
    assert_eq!(refused, Err(Refusal::Failed(why.into())));
    assert_eq!(thread.error().as_deref(), Some(why));
    pair.road.open();
    pair.window.engine.retry();
    until(&thread, "back", |t| t.read(|t| t.current()));
    // Nothing waited to be sent by itself.
    assert!(sent(&thread).is_empty());
    assert!(!pair.computer.received().contains("Are you there?"));
}

/// A thread with one prompt that runs and one that waits.
fn queued(pair: &Pair) -> (ThreadHandle, Look) {
    let (thread, look) = pair.started("First.");
    until(&thread, "running", |t| text(t).contains("lets you"));
    thread.take_news();
    thread.desk(Action::Enqueue("Next.".into())).unwrap();
    until(&thread, "queued", |t| {
        t.can_queue() && !t.queue().is_empty()
    });
    assert_eq!(sent(&thread), ["Next."]);
    (thread, look)
}

#[test]
fn a_queued_prompt_outlives_a_restart_of_the_computer() {
    let mut pair = Pair::new(&replay(TEXT, &[(" second (", "go")]));
    let (thread, _look) = queued(&pair);
    let file = pair.here.path().join("unsent.json");
    let kept = || fs::read_to_string(&file).unwrap();
    assert!(kept().contains("Next."));
    let entry = thread.queue().names().next().unwrap().to_owned();
    pair.restart_computer();
    until(&thread, "paused", |t| {
        t.queue().paused() && !t.busy() && t.read(|t| t.current())
    });
    assert_eq!(thread.queue().len(), 1);
    assert_eq!(thread.queue().names().next(), Some(entry.as_str()));
    assert_eq!(shown(&thread), shown(&pair.there()));
    assert_eq!(shown(&thread)[0].1, TurnState::Finished(Outcome::Abandoned));
    pair.computer.release("go");
    let there = pair.there();
    there.desk(Action::ResumeQueue).unwrap();
    until(&thread, "finished", |t| finished(t, 2));
    pair.window.until("known", |_| !kept().contains("Next."));
    assert!(thread.take_news().returned.is_empty());
    assert_eq!(thread.read(|t| t.record().draft.clone()), "");
    assert_eq!(pair.computer.received().matches("Next.").count(), 1);
}

#[test]
fn a_queued_prompt_that_the_computer_does_not_know_comes_back_once() {
    let mut pair = Pair::new(&replay(TEXT, &[(" second (", "go")]));
    let (thread, _look) = queued(&pair);
    pair.road.close();
    let there = pair.there();
    let first = there.queue().previews().next().unwrap().0;
    there.desk(Action::RemoveQueued(first)).unwrap();
    drop(there);
    pair.restart_computer();
    pair.road.open();
    pair.window.engine.retry();
    until(&thread, "given back", |t| {
        t.read(|t| t.record().draft == "Next.")
    });
    assert_eq!(thread.take_news().returned, ["Next."]);
    assert!(thread.error().unwrap().contains("can’t tell"));
    // The next start asks again and doesn't add the words a second time.
    pair.reopen();
    pair.window.connected();
    let thread = pair.window.only_thread();
    until(&thread, "asked again", |t| t.error().is_some());
    assert_eq!(thread.read(|t| t.record().draft.clone()), "Next.");
    // The same words are still the same prompt.
    let file = fs::read_to_string(pair.here.path().join("unsent.json")).unwrap();
    let file: Value = serde_json::from_str(&file).unwrap();
    let ids = file.pointer("/threads").unwrap().as_object().unwrap();
    let id = ids.values().next().unwrap()["sent"][0]["id"].clone();
    let _look = thread.look();
    until(&thread, "current", |t| t.read(|t| t.current()));
    pair.computer.release("go");
    thread.desk(Action::Submit("Next.".into())).unwrap();
    until(&thread, "finished", |t| finished(t, 2));
    let there = pair.there();
    finish(&there);
    let delivered = there.read(|t| serde_json::to_value(&t.record().deliveries).unwrap());
    assert_eq!(delivered[1]["id"], id);
    assert_eq!(pair.computer.received().matches("Next.").count(), 1);
}

#[test]
fn a_window_that_closes_too_early_asks_at_the_next_start() {
    // The computer has it.
    let mut pair = Pair::new(&replay(TEXT, &[]));
    let thread = pair.new_thread();
    pair.road.cut_at(Cut::Unheard("\"thread_started\""));
    thread.desk(Action::Submit("Only once.".into())).unwrap();
    pair.window.until("cut", |_| pair.road.was_cut());
    pair.reopen();
    pair.window.connected();
    let kept = || fs::read_to_string(pair.here.path().join("unsent.json")).unwrap();
    pair.window
        .until("known", |_| !kept().contains("Only once."));
    let thread = pair.window.only_thread();
    assert_eq!(thread.read(|t| t.record().draft.clone()), "");
    finish(&pair.there());
    assert_eq!(pair.computer.received().matches("Only once.").count(), 1);

    // It never got there. The words come back, and go under the same id.
    let mut pair = Pair::new(&replay(TEXT, &[]));
    let thread = pair.new_thread();
    pair.road.cut_at(Cut::Before("\"start_thread\""));
    thread.desk(Action::Submit("Only once.".into())).unwrap();
    pair.window.until("cut", |_| pair.road.was_cut());
    pair.reopen();
    pair.window.connected();
    let thread = pair.window.only_thread();
    until(&thread, "given back", |t| t.error().is_some());
    assert_eq!(thread.read(|t| t.record().draft.clone()), "Only once.");
    let _look = thread.look();
    thread.desk(Action::Submit("Only once.".into())).unwrap();
    until(&thread, "finished", |t| finished(t, 1));
    assert_eq!(thread.read(|t| t.record().draft.clone()), "");
    assert_eq!(pair.computer.received().matches("Only once.").count(), 1);
}

// Unsent text

#[test]
fn a_draft_stays_with_its_settings() {
    let mut pair = Pair::new(&replay(TEXT, &[]));
    let thread = pair.new_thread();
    assert!(pair.window.engine.watch_threads().threads.is_empty());
    let opus = Model {
        id: Some("opus".into()),
        ..Model::default()
    };
    thread.desk(Action::SetModel(opus.clone())).unwrap();
    thread
        .desk(Action::KeepDraft("Not finished".into()))
        .unwrap();
    // Closing the window saves what the last pause didn't.
    pair.road.close();
    pair.reopen();
    let thread = pair.window.only_thread();
    assert_eq!(thread.read(|t| t.record().draft.clone()), "Not finished");
    assert_eq!(thread.choice(), opus);
    assert_eq!(thread.state(), State::Draft);
    thread
        .desk(Action::KeepDraft(String::new().into()))
        .unwrap();
    pair.reopen();
    pair.window.until("read", |_| true);
    assert!(pair.window.engine.watch_threads().threads.is_empty());
    let kept = fs::read_dir(pair.here.path()).unwrap().count();
    assert_eq!(kept, 1, "only the file of unsent text");
}

#[test]
fn a_draft_returns_to_its_original_chat_after_it_disappears() {
    let mut pair = Pair::new(&replay(TEXT, &[]));
    let there = pair.computer.thread();
    there.desk(Action::Submit("Hello.".into())).unwrap();
    finish(&there);
    let record = there.record();
    let thread = pair.window.only_thread();
    let id = thread.id().to_owned();
    thread
        .desk(Action::KeepDraft("Still writing".into()))
        .unwrap();
    there.close();
    pair.window
        .until("chat removed", |engine| engine.thread(&id).is_none());

    pair.road.close();
    pair.reopen();
    pair.window.until("offline", |engine| {
        matches!(engine.reach(), Some(Reach::Waiting(_)))
    });
    assert!(pair.window.engine.watch_threads().threads.is_empty());

    pair.computer.engine.adopt(record, Model::default());
    pair.road.open();
    pair.window.engine.retry();
    let restored = pair.window.only_thread();
    assert_eq!(restored.id(), id);
    assert_eq!(restored.read(|t| t.record().draft.clone()), "Still writing");
}

#[test]
fn a_file_that_cannot_be_read_is_not_written_over() {
    for old in ["{\"version\": 9, \"threads\": {}}", "not json"] {
        let here = tempfile::tempdir().unwrap();
        fs::write(here.path().join("unsent.json"), old).unwrap();
        let (dial, dials) = puppet();
        let window = Window::open(here.path(), Auth::Channel, dial);
        let end = within(dials.recv()).unwrap().unwrap();
        end.greet(&[]);
        window.connected();
        let space = window.engine.spaces()[0].clone();
        let thread = window.engine.adopt(Record::new(space.root), space.model);
        thread.desk(Action::KeepDraft("New".into())).unwrap();
        window.engine.shutdown();
        let files = fs::read_dir(here.path()).unwrap();
        let mut found: Vec<String> = files
            .map(|file| fs::read_to_string(file.unwrap().path()).unwrap())
            .collect();
        found.sort_by_key(|text| text != old);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], old);
        assert!(found[1].contains("New"));
    }
}

#[test]
fn a_prompt_that_cannot_be_written_down_is_not_sent() {
    let here = tempfile::tempdir().unwrap();
    fs::write(here.path().join("blocker"), "").unwrap();
    let (dial, dials) = puppet();
    let window = Window::open(&here.path().join("blocker"), Auth::Channel, dial);
    let end = within(dials.recv()).unwrap().unwrap();
    end.greet(&[]);
    window.connected();
    let space = window.engine.spaces()[0].clone();
    let thread = window.engine.adopt(Record::new(space.root), space.model);
    thread.desk(Action::Submit("Hello.".into())).unwrap();
    until(&thread, "refused", |t| t.preparing().is_none());
    assert!(thread.error().unwrap().ends_with("Nothing was sent."));
    window.engine.retry();
    end.asked("ping");
    let rest: Vec<String> = std::iter::from_fn(|| end.incoming.try_recv().ok()).collect();
    assert!(rest.iter().all(|text| !text.contains("Hello.")));
}

// A computer that can't be trusted

/// A window that looks at one thread of a scripted computer.
fn puppet_pair() -> (Window, async_channel::Receiver<End>, End, tempfile::TempDir) {
    let here = tempfile::tempdir().unwrap();
    let (dial, dials) = puppet();
    let window = Window::open(here.path(), Auth::Channel, dial);
    let end = within(dials.recv()).unwrap().unwrap();
    end.greet(&["../../etc/passwd"]);
    window.connected();
    (window, dials, end, here)
}

#[test]
fn a_computer_that_was_updated_past_this_globe_says_so() {
    let (window, dials, end, _here) = puppet_pair();
    let thread = window.only_thread();
    let _look = thread.look();
    end.show("running");
    until(&thread, "current", |t| t.read(|t| t.current()));
    let before = shown(&thread);
    drop(end);
    let end = within(dials.recv()).unwrap().unwrap();
    end.say(&hello(2, 3));
    let refused = |engine: &Engine| matches!(engine.reach(), Some(Reach::Refused(Why::Update(_))));
    window.until("refused", refused);
    assert_eq!(shown(&thread), before);
    assert!(!thread.read(|t| t.current()));
    // Once this side is new enough, or the other is old again, a try is enough.
    window.engine.retry();
    let end = within(dials.recv()).unwrap().unwrap();
    end.greet(&["../../etc/passwd"]);
    end.show("done");
    until(&thread, "back", |t| t.read(|t| t.current()));
}

#[test]
fn rubbish_and_floods_end_the_connection_and_not_the_window() {
    let rubbish = [
        "{".to_owned(),
        "[".repeat(100_000),
        json!({"type": "reply", "id": 5}).to_string(),
        hello(1, 1).to_string(),
        "a".repeat(100 << 20),
    ];
    let (window, dials, mut end, _here) = puppet_pair();
    let thread = window.only_thread();
    let _look = thread.look();
    for text in rubbish {
        end.show("running");
        until(&thread, "current", |t| t.read(|t| t.current()));
        end.outgoing.send_blocking(text).unwrap();
        window.until("over", |engine| engine.reach() != Some(Reach::Connected));
        assert_eq!(shown(&thread).len(), 1, "the copy stays");
        window.engine.retry();
        end = within(dials.recv()).unwrap().unwrap();
        end.greet(&["../../etc/passwd"]);
    }
    end.show("running");
    until(&thread, "current", |t| t.read(|t| t.current()));
}

/// A client takes a few more turns or items in one message, and no message that
/// is much larger than 16 MiB.
const MOST: usize = 49_000;

/// As many entries as one message can have, but `most` at the most.
fn many(most: usize, entry: impl Fn(usize) -> String) -> String {
    let mut text = "[".to_owned();
    for n in 0..most {
        let next = entry(n);
        // There is some room for what is around it.
        if text.len() + next.len() > (16 << 20) - 1000 {
            break;
        }
        text.push_str(if n == 0 { "" } else { "," });
        text.push_str(&next);
    }
    text + "]"
}

/// Puts a long list where the message says `HERE`.
fn with(message: &Value, list: &str) -> String {
    message.to_string().replace("\"HERE\"", list)
}

/// How long asking whether it is `done` ever took.
fn longest(done: impl Fn() -> bool) -> Duration {
    let start = Instant::now();
    let mut longest = Duration::ZERO;
    loop {
        let asked = Instant::now();
        let done = done();
        longest = longest.max(asked.elapsed());
        if done {
            return longest;
        }
        std::thread::sleep(Duration::from_millis(1));
        assert!(start.elapsed() < Duration::from_secs(60), "it never ends");
    }
}

/// Drawing a frame may wait this long at the very most. Such a message takes a
/// few hundredths of a second, and minutes if something in it is looked for in
/// all of it each time.
const HELD: Duration = Duration::from_millis(500);

#[test]
fn a_full_message_never_holds_a_thread() {
    let (window, _dials, end, _here) = puppet_pair();
    let thread = window.only_thread();
    let _look = thread.look();
    let watch = end.show("running");
    until(&thread, "current", |t| t.read(|t| t.current()));
    let watch_id = &watch["id"];
    let changes = |seq: u32, list: String| {
        let cursor = json!({"run": "run-1", "seq": seq});
        with(
            &json!({"type": "changes", "watch": watch_id, "cursor": cursor, "changes": "HERE"}),
            &list,
        )
    };
    let snapshot = |seq: u32, turns: Value, list: String| {
        let cursor = json!({"run": "run-1", "seq": seq});
        with(
            &json!({"type": "snapshot", "watch": watch_id, "cursor": cursor, "turns": turns,
                "earlier": false}),
            &list,
        )
    };
    let status = |prompts: Value, requests: Value, list: String| {
        let settings = json!({"model": {"provider": "claude", "id": "opus"},
            "effort": "high", "permissions": "manual"});
        with(
            &json!({"type": "status", "watch": watch_id, "status": {"state": "running",
                "queue": {"paused": true, "prompts": prompts}, "requests": requests,
                "settings": settings, "unread": false}}),
            &list,
        )
    };
    let item = |n: usize| format!(r#"{{"id":"{n}","kind":"text","text":"","state":"done"}}"#);
    let turn = |n: usize| format!(r#"{{"id":"{n}","prompt":null,"state":"completed","items":[]}}"#);
    let put_item = |n| {
        let item = item(n);
        format!(r#"{{"change":"put_item","turn":"1","item":{item}}}"#)
    };
    let one = json!([{"id": "1", "prompt": null, "state": "running", "items": "HERE"}]);
    let messages = [
        (
            "new turns",
            changes(
                2,
                many(MOST, |n| {
                    format!(r#"{{"change":"put_turn","turn":{}}}"#, turn(n))
                }),
            ),
        ),
        ("turns", snapshot(3, json!("HERE"), many(MOST, turn))),
        ("items", snapshot(4, one, many(MOST, item))),
        ("the same items", changes(5, many(MOST, put_item))),
        (
            "text",
            changes(
                6,
                many(MOST, |n| {
                    format!(r#"{{"change":"append","turn":"1","item":"{n}","text":"a"}}"#)
                }),
            ),
        ),
        (
            "prompts",
            status(
                json!("HERE"),
                json!([]),
                many(usize::MAX, |n| format!(r#"{{"text":"{n}"}}"#)),
            ),
        ),
        (
            "requests",
            status(
                json!([]),
                json!("HERE"),
                many(usize::MAX, |n| {
                    format!(r#"{{"id":"{n}","kind":"question","questions":[],"deny_text":"sent"}}"#)
                }),
            ),
        ),
    ];
    for (n, (what, message)) in messages.into_iter().enumerate() {
        let least = if n < 5 { MOST } else { 1_000 };
        let states = [
            ("waiting", State::Waiting),
            ("stopping", State::Stopping),
            ("done", State::Done),
        ];
        let (word, state) = states[n % 3];
        let start = Instant::now();
        end.outgoing.send_blocking(message).unwrap();
        // It comes after that one.
        end.status(&watch, word);
        let held = longest(|| thread.state() == state);
        let taken = thread.read(|t| {
            let session = &t.record().session;
            let items = session.turns().iter().map(|turn| turn.items.len());
            let queue = t.queue().prompts().count();
            items.map(|n| n + 1).sum::<usize>() + queue + session.requests().len()
        });
        assert!(taken >= least, "{what}: only {taken}");
        println!("{what}: held {held:?} of {:?}", start.elapsed());
        assert!(held < HELD, "{what}: {held:?}");
    }
}

#[test]
fn a_full_list_never_holds_the_window() {
    let here = tempfile::tempdir().unwrap();
    let (dial, dials) = puppet();
    let window = Window::open(here.path(), Auth::Channel, dial);
    let end = within(dials.recv()).unwrap().unwrap();
    let watch = end.greet(&["last"]);
    window.connected();
    let engine = &window.engine;
    // A new thread whose first prompt has no answer yet.
    let space = engine.spaces()[0].clone();
    let thread = engine.adopt(Record::new(space.root), space.model);
    let list = |name: &str, first: usize, id: &str| {
        let spaces: Vec<Value> = (0..1_000)
            .map(|n| {
                json!({"id": format!("space-{}", n + first), "name": name, "symbol": "P",
                    "colors": ["#ffaf8c", "#bba6ff"], "model": {"provider": "claude"}})
            })
            .collect();
        let threads: Vec<Value> = (0..20_000)
            .map(|n| {
                let mut thread = listed(&format!("{id}{n}"), "done");
                let space = if id.is_empty() { n % 1_000 + first } else { 1 };
                thread["space"] = json!(format!("space-{space}"));
                thread["title"] = json!(name);
                thread
            })
            .collect();
        json!({"type": "list", "watch": watch, "spaces": spaces, "threads": threads})
    };
    for (what, message) in [
        ("new", list("new", 0, "")),
        ("other names", list("other names", 0, "")),
        ("other spaces", list("other spaces", 1_000, "")),
        ("one space", list("one space", 0, "a")),
    ] {
        let start = Instant::now();
        end.say(&message);
        let held = longest(|| engine.spaces()[0].name == what);
        println!("{what}: held {held:?}, shown after {:?}", start.elapsed());
        // The computer that drives the copies takes the next wish.
        engine.retry();
        end.asked("ping");
        println!("{what}: over after {:?}", start.elapsed());
        assert_eq!(engine.watch_threads().threads.len(), 20_000);
        assert!(held < HELD, "{what}: {held:?}");
    }
    thread.desk(Action::Submit("Hello.".into())).unwrap();
    end.asked("start_thread");
    let start = Instant::now();
    end.say(&list("while one starts", 0, "b"));
    engine.retry();
    end.asked("ping");
    println!("while one starts: over after {:?}", start.elapsed());
}

#[test]
fn nothing_waits_for_a_computer_that_never_answers() {
    let here = tempfile::tempdir().unwrap();
    let (dial, dials) = puppet();
    let window = Window::open(here.path(), Auth::Channel, dial);
    let _silent = within(dials.recv()).unwrap().unwrap();
    let thread = window
        .engine
        .adopt(Record::new("/dev/null/x".into()), Model::default());
    let _look = thread.look();
    let start = Instant::now();
    for action in actions(&thread) {
        let _ = thread.desk(action);
    }
    thread.load_earlier();
    window.engine.retry();
    window.engine.shutdown();
    assert!(start.elapsed() < Duration::from_secs(2));

    // One that never reads fills the way there, which ends the connection.
    let (window, _dials, _end, _here) = {
        let here = tempfile::tempdir().unwrap();
        let (ends, dials) = async_channel::unbounded();
        let dial = move || {
            let (outgoing, incoming) = async_channel::bounded(1);
            let (theirs, ours) = async_channel::bounded(1);
            theirs.try_send(hello(1, 1).to_string()).unwrap();
            let _ = ends.try_send((incoming, theirs));
            globe_engine::engine::Carrier {
                outgoing,
                incoming: ours,
                activity: None,
            }
        };
        let window = Window::open(here.path(), Auth::Channel, dial);
        let end = within(dials.recv()).unwrap().unwrap();
        (window, dials, end, here)
    };
    window.until("over", |engine| {
        matches!(engine.reach(), Some(Reach::Waiting(_)))
    });
}

#[test]
fn a_new_thread_never_shows_twice() {
    let here = tempfile::tempdir().unwrap();
    let (dial, dials) = puppet();
    let window = Window::open(here.path(), Auth::Channel, dial);
    let end = within(dials.recv()).unwrap().unwrap();
    let list = end.greet(&[]);
    window.connected();
    let space = window.engine.spaces()[0].clone();
    let thread = window.engine.adopt(Record::new(space.root), space.model);
    let _look = thread.look();
    let titles = || -> Vec<String> {
        let threads = window.engine.watch_threads().threads.into_iter();
        let mut titles: Vec<_> = threads.map(|t| t.summary.title.to_string()).collect();
        titles.sort();
        titles
    };
    let put = |id: &str| {
        end.say(&json!({"type": "put_thread", "watch": list, "thread": listed(id, "running")}));
    };
    // The list has it before the reply does, and another one with it.
    let send = || {
        thread.desk(Action::Submit("Hello.".into())).unwrap();
        end.asked("start_thread")
    };
    let start = send();
    assert_eq!(start["space"], "space-1");
    assert_eq!(start["settings"]["model"]["id"], "opus");
    put("new-1");
    put("other");
    end.say(
        &json!({"type": "put_space", "watch": list, "space": {"id": "space-2",
        "name": "tides", "symbol": "T", "colors": ["#000000", "rubbish"],
        "model": {"provider": "claude"}}}),
    );
    window.until("later news", |engine| engine.spaces().len() == 2);
    assert_eq!(titles(), ["New thread"]);
    end.reply(&start, json!({"kind": "thread_started", "thread": "new-1"}));
    window.until("the other one", |_| titles().len() == 2);
    assert_eq!(titles(), ["Thread new-1", "Thread other"]);
    assert_eq!(
        thread.read(|t| t.summary().title.to_string()),
        "Thread new-1"
    );
    assert_eq!(end.asked("watch_thread")["thread"], "new-1");

    // When nobody can tell, it shows as another one until that is known.
    let thread = window.engine.adopt(
        Record::new(window.engine.spaces()[0].root.clone()),
        Model::default(),
    );
    thread.desk(Action::Submit("Hello.".into())).unwrap();
    let start = end.asked("start_thread");
    put("new-2");
    end.say(&json!({"type": "reply", "id": start["id"],
        "error": {"code": "outcome_unknown", "message": "?"}}));
    window.until("both", |_| titles().contains(&"Thread new-2".into()));
    thread.desk(Action::Submit("Hello.".into())).unwrap();
    let again = end.asked("start_thread");
    assert_eq!(again["id"], start["id"]);
    end.reply(&again, json!({"kind": "thread_started", "thread": "new-2"}));
    until(&thread, "started", |t| t.preparing().is_none());
    assert_eq!(titles(), ["Thread new-1", "Thread new-2", "Thread other"]);
    assert_eq!(
        thread.read(|t| t.summary().title.to_string()),
        "Thread new-2"
    );
}

// What never happens here

/// One of each action. A new one has to be added here to compile.
#[test]
fn what_an_agent_changed_there_is_read_here() {
    let pair = Pair::with(&replay(TEXT, &[]), |computer| {
        let project = computer.project();
        computer::git(&project, &["init", "-b", "main"]);
        computer::git(&project, &["commit", "--allow-empty", "-m", "Base"]);
        let mut record = Record::new(project);
        record.session.import_exchange("Hi".into(), "Hello".into());
        let (_, root) = computer.branched(record);
        fs::write(root.join("new.txt"), "First.\n").unwrap();
    });
    let thread = pair.window.only_thread();
    assert!(thread.shows_changes());
    // Nobody has to look at the thread for it.
    let list = within(thread.list_changes().recv())
        .unwrap()
        .unwrap()
        .unwrap();
    let [file] = &list.files[..] else {
        panic!("{list:?}");
    };
    assert_eq!((file.path.as_str(), file.added), ("new.txt", Some(1)));
    let read = || {
        within(thread.read_change(file.id.clone()).recv())
            .unwrap()
            .unwrap()
    };
    assert!(read().unwrap().diff.ends_with("\n+First.\n"));

    // The answer never comes, and the one who waits hears so.
    pair.road.cut_at(Cut::Unheard("change_diff"));
    let lost = read().unwrap_err();
    assert_eq!(lost.message, "Studio can’t be reached.");
    assert!(pair.road.was_cut());
    let new = pair.new_thread();
    assert!(!new.shows_changes());
}

#[test]
fn an_older_globe_is_never_asked_for_changes() {
    let here = tempfile::tempdir().unwrap();
    let (dial, dials) = puppet();
    let window = Window::open(here.path(), Auth::Channel, dial);
    let end = within(dials.recv()).unwrap().unwrap();
    end.greet_as(&["organize"], &["thread-1"]);
    window.connected();
    let thread = window.only_thread();
    assert!(!thread.shows_changes());
    let refused = within(thread.list_changes().recv()).unwrap().unwrap();
    assert_eq!(
        refused.unwrap_err().message,
        "Update Globe on your computer to do that."
    );
    window.engine.shutdown();
    while let Ok(text) = end.incoming.recv_blocking() {
        assert!(!text.contains("list_changes"), "{text}");
    }
}

fn actions(thread: &ThreadHandle) -> Vec<Action> {
    let request = globe_core::session::RequestId::new("request-1");
    let all = vec![
        Action::LookForRepository,
        Action::TogglePin,
        Action::MarkRead,
        Action::Hold(false),
        Action::SetDefault(Model::default()),
        Action::Remember,
        Action::KeepDraft("Words".into()),
        Action::Save,
        Action::SaveIfDirty,
        Action::Rename("Name".into()),
        Action::ToggleSettled,
        Action::SettleIfIdle {
            now_ms: u64::MAX,
            in_use: false,
        },
        Action::Submit("Go.".into()),
        Action::Enqueue("Go on.".into()),
        Action::Stop,
        Action::Answer {
            request,
            reply: Reply::Allow { choices: vec![] },
        },
        Action::ResumeQueue,
        Action::HoldQueued(Some(0)),
        Action::RemoveQueued(0),
        Action::SetModel(thread.choice()),
        Action::SetEffort("high".into()),
        Action::StartFresh(0),
        Action::ChangePermissionsAtTheComputer(Permissions::Bypass),
        Action::OpenFolder,
        Action::CreateWorktree {
            branch: "globe/new".into(),
            base: None,
        },
        Action::ClearError,
        Action::Report("Oh".into()),
        Action::FailFolder("Oh".into()),
        Action::OpenTranscript,
        Action::SetInstructions(Some(true)),
        Action::Discard(globe_core::session::Picture {
            file: "a.png".into(),
            width: 1,
            height: 1,
        }),
        Action::RewriteQueued {
            number: 0,
            text: "Changed".into(),
        },
        Action::AllowForSessionAtTheComputer {
            request: globe_core::session::RequestId::new("request-1"),
        },
        Action::AskAgain,
        Action::RecreateFolder,
        Action::NoteOutside(1),
        Action::CountOutside,
        Action::GoOnAt {
            at_ms: 1,
            again: true,
        },
        Action::Stay,
        Action::UseSelection,
        Action::StartOn(Permissions::Manual),
        Action::ChangePermissionsAtTheComputer(Permissions::Plan),
        Action::ChangePermissionsAtTheComputer(Permissions::Edits),
        Action::NotePull(None),
    ];
    let mut kinds: Vec<usize> = all.iter().map(kind).collect();
    kinds.dedup();
    assert_eq!(kinds, (0..KINDS).collect::<Vec<_>>());
    all
}

const KINDS: usize = 44;

fn kind(action: &Action) -> usize {
    match action {
        Action::LookForRepository => 0,
        Action::TogglePin => 1,
        Action::MarkRead => 2,
        Action::Hold(_) => 3,
        Action::SetDefault(_) => 4,
        Action::Remember => 5,
        Action::KeepDraft(_) => 6,
        Action::Save => 7,
        Action::SaveIfDirty => 8,
        Action::Rename(_) => 9,
        Action::ToggleSettled => 10,
        Action::SettleIfIdle { .. } => 11,
        Action::Submit(_) => 12,
        Action::Enqueue(_) => 13,
        Action::Stop => 14,
        Action::Answer { .. } => 15,
        Action::ResumeQueue => 16,
        Action::HoldQueued(_) => 17,
        Action::RemoveQueued(_) => 18,
        Action::SetModel(_) => 19,
        Action::SetEffort(_) => 20,
        Action::StartFresh(_) => 21,
        Action::ChangePermissionsAtTheComputer(Permissions::Plan) => 41,
        Action::ChangePermissionsAtTheComputer(Permissions::Edits) => 42,
        Action::ChangePermissionsAtTheComputer(_) => 22,
        Action::OpenFolder => 23,
        Action::CreateWorktree { .. } => 24,
        Action::ClearError => 25,
        Action::Report(_) => 26,
        Action::FailFolder(_) => 27,
        Action::OpenTranscript => 28,
        Action::SetInstructions(_) => 29,
        Action::Discard(_) => 30,
        Action::RewriteQueued { .. } => 31,
        Action::AllowForSessionAtTheComputer { .. } => 32,
        Action::AskAgain => 33,
        Action::RecreateFolder => 34,
        Action::NoteOutside(_) => 35,
        Action::NotePull(_) => 43,
        Action::CountOutside => 36,
        Action::GoOnAt { .. } => 37,
        Action::Stay => 38,
        Action::UseSelection => 39,
        Action::StartOn(_) => 40,
    }
}

/// Every action, in every state a thread there can have, with a program that
/// would leave a mark if anything started it.
#[test]
fn no_action_runs_or_saves_anything_here() {
    // A Globe from before others could organize its threads, and one of today.
    for features in [&[][..], &["organize", "something-new"]] {
        no_action_of(features);
    }
}

fn no_action_of(features: &[&str]) {
    let here = tempfile::tempdir().unwrap();
    let (dial, dials) = puppet();
    let window = Window::open(here.path(), Auth::Channel, dial);
    let end = within(dials.recv()).unwrap().unwrap();
    end.greet_as(features, &["../../etc/passwd"]);
    window.connected();
    let mark = here.path().join("ran");
    let program = here.path().join("agent");
    globe_testing::script(
        &program,
        &format!("#!/bin/sh\ntouch '{}'\n", mark.display()),
    );
    window.engine.use_program(program.clone());
    let known = window.only_thread();
    known.use_program(program);
    let _look = known.look();
    let watch = end.show("done");
    until(&known, "current", |t| t.read(|t| t.current()));
    let space = window.engine.spaces()[0].clone();
    let new = window.engine.adopt(Record::new(space.root), space.model);
    // Refuses all that is asked of it, so that the next round starts afresh.
    let (asked, answers) = (end.incoming.clone(), end.outgoing.clone());
    std::thread::spawn(move || {
        while let Ok(text) = asked.recv_blocking() {
            let asked: Value = serde_json::from_str(&text).unwrap();
            let refusal = json!({"type": "reply", "id": asked["id"],
                "error": {"code": "busy", "message": "Not now."}});
            let _ = answers.send_blocking(refusal.to_string());
        }
    });
    let states = ["new", "running", "waiting", "stopping", "done", "failed"];
    for thread in [&known, &new] {
        for state in states {
            end.status(&watch, state);
            until(thread, "in the state", |t| {
                let _ = t.desk(Action::ClearError);
                match t.id() == known.id() {
                    true => t.state().label().to_lowercase() == state,
                    false => !t.busy(),
                }
            });
            for action in actions(thread) {
                let allowed = thread.allows(&action);
                let organizes = matches!(kind(&action), 1 | 9..=10 | 16..=18 | 21);
                let offered = !features.is_empty() && thread.id() == known.id();
                let kind = kind(&action);
                let elsewhere = matches!(kind, 23 | 24 | 29 | 31..=43)
                    || kind == 22 && thread.id() == known.id()
                    || organizes && !offered;
                assert_eq!(allowed, !elsewhere, "{action:?}");
                let acted = thread.desk(action.clone());
                assert_eq!(acted == Err(Refusal::Elsewhere), !allowed, "{action:?}");
                assert_eq!(thread.agent(), None, "{action:?}");
                assert!(!thread.repository(), "{action:?}");
                let notices = thread.take_news().notices;
                let folder = |n: &Notice| matches!(n, Notice::Ready(_) | Notice::Moved);
                assert!(!notices.iter().any(folder), "{action:?}");
                thread.read(|thread| {
                    assert!(thread.workspace().is_none() && thread.target().is_none());
                    assert!(!thread.needs_worktree() && !thread.can_branch());
                    assert!(thread.record().worktree().is_none());
                    assert!(!thread.settled());
                    let project = &thread.record().project;
                    assert!(project.starts_with("/dev/null"));
                    assert!(fs::create_dir_all(project).is_err());
                });
            }
        }
    }
    // Another client of this Globe can't reach them either.
    let refused = window.engine.stop("change", known.id(), 0).recv_blocking();
    assert!(refused.unwrap().is_err());
    assert!(window.engine.archive().is_none());
    window.engine.shutdown();
    assert!(!mark.exists(), "an agent ran");
    let files = fs::read_dir(here.path()).unwrap();
    let mut names: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["agent", "unsent.json"]);
}

/// What ten streaming copies cost. The computer tells at most about 80 times a
/// second what a thread's agent said, so a minute of it is replayed as fast as
/// it goes.
#[test]
fn ten_streaming_copies_take_little_time() {
    const SECONDS: u32 = 60;
    const RATE: u32 = 80;
    let here = tempfile::tempdir().unwrap();
    let (dial, dials) = puppet();
    let window = Window::open(here.path(), Auth::Channel, dial);
    let end = within(dials.recv()).unwrap().unwrap();
    let names: Vec<String> = (0..10).map(|n| format!("thread-{n}")).collect();
    end.greet(&names.iter().map(String::as_str).collect::<Vec<_>>());
    window.connected();
    window.until("listed", |engine| {
        engine.watch_threads().threads.len() == 10
    });
    let threads: Vec<ThreadHandle> = window
        .engine
        .watch_threads()
        .threads
        .iter()
        .map(|listed| window.engine.thread(&listed.id).unwrap())
        .collect();
    let looks: Vec<Look> = threads.iter().map(ThreadHandle::look).collect();
    let watches: Vec<Value> = threads.iter().map(|_| end.show("running")).collect();
    for thread in &threads {
        until(thread, "current", |t| t.read(|t| t.current()));
    }
    let messages: Vec<String> = (2..2 + SECONDS * RATE)
        .flat_map(|seq| {
            watches.iter().map(move |watch| {
                let change = json!({"change": "append", "turn": "1", "item": "1",
                    "text": "some more words "});
                json!({"type": "changes", "watch": watch["id"],
                    "cursor": {"run": "run-1", "seq": seq}, "changes": [change]})
                .to_string()
            })
        })
        .collect();
    let bytes = messages.len() / 10 * "some more words ".len();
    let start = Instant::now();
    for message in messages {
        end.outgoing.send_blocking(message).unwrap();
    }
    for thread in &threads {
        until(thread, "all there", |t| text(t).len() == bytes);
    }
    let share = start.elapsed().as_secs_f64() / f64::from(SECONDS);
    println!("ten streaming copies take {:.2}% of a core", share * 100.);
    assert!(share < 0.10, "{share}");
    drop(looks);
}
