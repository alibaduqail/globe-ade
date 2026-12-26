use super::Chat;
use crate::{
    archive::Worker,
    history::{History, Record},
};
use globe_core::session::{Ask, ItemContent};
use globe_engine::thread::Thread;
use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;
use std::{
    fs,
    time::{Duration, Instant},
};

pub(super) fn open<'a>(
    cx: &'a mut TestAppContext,
    record: Record,
    worker: &Worker,
) -> (Entity<Chat>, &'a mut VisualTestContext) {
    let archive = worker.archive.clone();
    let (root, cx) = cx.add_window_view(move |w, cx| {
        let chat = cx.new(|cx| Chat::new(record, Some(archive), cx));
        chat.update(cx, |chat, cx| chat.draft_focus(w, cx).focus(w, cx));
        Root::new(chat, w, cx)
    });
    let chat = root.read_with(cx, |r, _| r.view().clone().downcast::<Chat>().unwrap());
    cx.simulate_resize(size(px(740.), px(520.)));
    cx.run_until_parked();
    (chat, cx)
}

pub(super) fn click(cx: &mut VisualTestContext, name: &'static str) {
    // A request takes an answer only once it could have been seen.
    if matches!(name, "allow" | "deny" | "allow-session" | "read-on") {
        settle(cx);
    }
    // In a small window that takes some reading first.
    while name == "allow" && cx.debug_bounds("read-on").is_some() {
        click(cx, "read-on");
        settle(cx);
    }
    let position = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("missing {name}"))
        .center();
    cx.simulate_click(position, Modifiers::default());
}

pub(super) fn settle(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
}

/// Presses a line of the menu that the thread's name opens, or the button of the
/// same name if the bar shows one.
pub(super) fn pick(cx: &mut VisualTestContext, name: &'static str) {
    if cx.debug_bounds(name).is_none() {
        click(cx, "thread-name");
        cx.run_until_parked();
    }
    click(cx, name);
}

fn wait(chat: &Entity<Chat>, cx: &mut VisualTestContext, condition: impl Fn(&Chat) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(75);
    while !chat.read_with(cx, |chat, _| condition(chat)) {
        assert!(
            Instant::now() < deadline,
            "timed out, last state {:?}",
            chat.read_with(cx, |chat, _| (chat.thread.state(), chat.thread.error()))
        );
        std::thread::sleep(Duration::from_millis(20));
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
    }
    // The engine is ahead of the window until the window has heard.
    cx.run_until_parked();
}

/// Stops the storage once it has all that this chat asked to save. Over a link
/// the engine may not have heard of the last click yet.
fn finish(worker: &mut Worker, chat: &Entity<Chat>, cx: &mut VisualTestContext) {
    chat.read_with(cx, |chat, _| chat.thread.drain_saves());
    worker.finish();
}

/// The agent has the prompt, or it came to nothing.
fn begun(chat: &Chat) -> bool {
    let open = |thread: &Thread| thread.record().session.turn_open();
    chat.thread.read(open) || !chat.thread.busy()
}

/// Waits for something outside the chat, such as a file that a shell writes.
fn wait_for(
    cx: &mut VisualTestContext,
    what: &str,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(75);
    while !ready(cx) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
    }
}

#[gpui::test]
#[ignore = "uses the signed-in Claude Code account and a temporary project"]
fn real_claude_approval_and_resume(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let path = root.join("globe-check.txt");
    let storage = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(storage.path().to_owned());
    let (chat, view) = open(cx, Record::new(root.clone()), &worker);
    view.simulate_input("Remember the phrase jade falcon for later. Use only the Write tool to create globe-check.txt in the current directory containing just OK. Then reply DONE.");
    view.simulate_keystrokes("enter");
    assert!(view.debug_bounds("stop").is_some());
    wait(&chat, view, |chat| {
        !chat.thread.busy() || chat.thread.request_id().is_some()
    });
    chat.read_with(view, |chat, _| {
        let record = chat.thread.record();
        let request = record.session.requests().first().unwrap_or_else(|| {
            panic!(
                "no permission request: {:?} {:?}",
                chat.thread.error(),
                chat.thread.record().session.turns()
            )
        });
        let Ask::Permission { tool, input, .. } = &request.ask else {
            panic!("expected permission")
        };
        assert_eq!(tool, "Write");
        assert_eq!(input["file_path"].as_str(), path.to_str());
        assert_eq!(input["content"].as_str().unwrap().trim(), "OK");
    });
    assert!(!path.exists());
    click(view, "allow");
    wait(&chat, view, |chat| !chat.thread.busy());
    assert_eq!(fs::read_to_string(&path).unwrap().trim(), "OK");
    assert_eq!(
        chat.read_with(view, |chat, _| chat.thread.state().label()),
        "Done"
    );
    chat.update(view, |chat, _| chat.shutdown());
    worker.finish();
    let saved = History::new(storage.path().to_owned())
        .load(&root)
        .unwrap()
        .remove(0);
    let initial = saved.session.turns()[0].clone();
    let id = saved.session.info().unwrap().id.clone();
    let worker = Worker::start(storage.path().to_owned());
    let (chat, view) = open(cx, saved, &worker);
    view.simulate_input(
        "Which phrase did I ask you to remember? Reply only with the phrase. No tools.",
    );
    click(view, "send");
    wait(&chat, view, |chat| !chat.thread.busy());
    chat.read_with(view, |chat, _| {
        let session = &chat.thread.record().session;
        assert_eq!(session.info().unwrap().id, id);
        assert_eq!(session.turns().len(), 2);
        assert_eq!(session.turns()[0], initial);
        let reply = &session.turns()[1];
        let remembered = reply.items.iter().any(|item| {
            matches!(&item.content, ItemContent::Text(t) if t.to_lowercase().contains("jade falcon"))
        });
        assert!(remembered, "{reply:?}");
    });
    chat.update(view, |chat, _| chat.shutdown());
}

#[gpui::test]
fn failed_launch_keeps_multiline_draft_and_allows_retry(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(dir.path().into());
    let (chat, cx) = open(cx, Record::new(dir.path().to_owned()), &worker);
    chat.update(cx, |chat, _| {
        chat.thread.use_program(dir.path().join("missing"))
    });
    cx.simulate_input("one");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("two");
    click(cx, "send");
    wait(&chat, cx, |chat| chat.thread.agent().is_none());
    chat.read_with(cx, |chat, cx| {
        assert_eq!(chat.draft_field().unwrap().read(cx).value(), "one\ntwo");
        assert!(chat.thread.error().is_some());
        assert!(chat.thread.record().session.turns().is_empty());
    });
    assert!(cx.debug_bounds("send").is_some());
    chat.update(cx, |chat, _| chat.shutdown());
    worker.finish();
    let saved = History::new(dir.path().into()).load(dir.path()).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].draft, "one\ntwo");
    assert!(saved[0].unsent());
}

impl Chat {
    pub(crate) fn submit_to(
        &mut self,
        executable: std::path::PathBuf,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.thread.use_program(executable);
        self.submit(window, cx);
    }

    pub(crate) fn turns(&self) -> Vec<std::sync::Arc<globe_core::session::Turn>> {
        self.thread.record().session.turns().to_vec()
    }

    /// Takes updates as if the running agent had said them.
    pub(crate) fn receive(
        &mut self,
        updates: impl Iterator<Item = globe_core::runtime::Update>,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.thread.feed(updates);
        self.hear(window, cx);
    }

    pub(crate) fn feed(
        &mut self,
        events: Vec<globe_core::session::Event>,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let updates = events.into_iter().map(globe_core::runtime::Update::Event);
        self.receive(updates, window, cx);
    }

    pub(crate) fn checkpoint(&mut self, cx: &mut gpui::Context<Self>) {
        self.save(cx);
    }

    /// Fails in the way an unusable model does when the user sends a prompt.
    pub(crate) fn fail_validation(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let mut model = self.model(cx);
        model.id = Some("-invalid".into());
        assert!(model.validate().is_err());
        self.thread
            .desk_with(|thread| thread.record_mut().model = Some(model));
        self.draft(window, cx)
            .update(cx, |draft, cx| draft.set_value("Go", window, cx));
        self.submit(window, cx);
    }

    /// The whole reply at the end, and the part of it the last row shows.
    /// White space is collapsed, because Markdown drops some of it.
    pub(crate) fn reply_and_drawn_tail(&self, cx: &gpui::App) -> (String, Option<String>) {
        let turns = self.turns();
        let item = turns.last().unwrap().items.last().unwrap();
        let ItemContent::Text(reply) = &item.content else {
            panic!("not a reply");
        };
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let live = self.shown.as_ref().map(|shown| shown.live.read(cx));
        let drawn = live.and_then(|live| live.drawn_tail(cx));
        (words(reply), drawn.as_deref().map(words))
    }

    /// Every text of the transcript as it is drawn, a line each.
    pub(crate) fn transcript(&self, cx: &gpui::App) -> String {
        let live = self.shown.as_ref().map(|shown| shown.live.read(cx));
        live.map(|live| live.text()).unwrap_or_default()
    }

    /// What is at the top of the transcript, and how far above it that starts.
    pub(crate) fn reading_now(&self, cx: &gpui::App) -> (String, gpui::Pixels) {
        self.shown.as_ref().unwrap().live.read(cx).reading_now()
    }

    /// Whether the other computer keeps what is shown up to date.
    pub(crate) fn is_current(&self) -> bool {
        self.thread.read(globe_engine::thread::Thread::current)
    }

    /// How long the text of the only reply is, drawn or not.
    pub(crate) fn reply_length(&self) -> usize {
        self.thread.read(|thread| {
            let items = thread
                .record()
                .session
                .turns()
                .iter()
                .flat_map(|t| &t.items);
            let text = items.filter_map(|item| match &item.content {
                ItemContent::Text(text) => Some(text.len()),
                _ => None,
            });
            text.sum()
        })
    }

    /// What the screen with the changes says, while it is open.
    pub(crate) fn review_text(&self, cx: &gpui::App) -> Option<String> {
        match &self.page {
            super::Page::Review(review) => Some(review.read(cx).text()),
            _ => None,
        }
    }

    /// What the chat says went wrong.
    pub(crate) fn problem(&self) -> Option<String> {
        self.thread.error()
    }

    pub(crate) fn draft_text(&self, cx: &gpui::App) -> Option<String> {
        Some(self.draft_field()?.read(cx).value().to_string())
    }

    /// Blocks until the archive has finished every job queued before this one.
    pub(crate) fn drain(&self) {
        self.thread.drain_saves();
    }

    pub(crate) fn receive_partial_reply(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        use globe_core::{
            runtime::Update,
            session::{BlockId, BlockKind, Command, Event},
        };
        let block: BlockId = serde_json::from_str("1").unwrap();
        for event in [
            Event::Sent(Command::Prompt("What happened?".into())),
            Event::BlockStarted {
                block,
                kind: BlockKind::Text,
            },
            Event::BlockDelta {
                block,
                text: "So far".into(),
            },
        ] {
            self.receive(std::iter::once(Update::Event(event)), window, cx);
        }
    }
}

#[gpui::test]
fn request_buttons_send_the_displayed_decision(cx: &mut TestAppContext) {
    use globe_core::{
        claude,
        session::{Command, Decision},
    };
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    for (fixture, button) in [
        (
            include_str!("../../../../fixtures/claude-code/permission-allow.jsonl"),
            "allow",
        ),
        (
            include_str!("../../../../fixtures/claude-code/permission-deny.jsonl"),
            "deny",
        ),
        (
            include_str!("../../../../fixtures/claude-code/permission-interrupt.jsonl"),
            "stop",
        ),
        (
            include_str!("../../../../fixtures/claude-code/ask-question.jsonl"),
            "question",
        ),
    ] {
        let project = tempfile::tempdir().unwrap();
        let program = project.path().join("replay");
        let mut script = String::from("#!/bin/sh\nset -eu\n");
        let mut expected = None;
        for line in fixture.lines() {
            let step: serde_json::Value = serde_json::from_str(line).unwrap();
            let msg = step["msg"].to_string();
            match step["dir"].as_str() {
                Some("in") => {
                    expected = Some(claude::parse_host_line(&msg).unwrap().command);
                    script.push_str("IFS= read -r line\nprintf '%s' \"$line\" > received\n");
                }
                Some("out") => script.push_str(&format!(
                    "printf '%s\\n' '{}'\n",
                    msg.replace('\'', "'\\''")
                )),
                _ => {}
            }
        }
        globe_testing::script(&program, &script);
        let worker = Worker::start(project.path().into());
        let (chat, view) = open(cx, Record::new(project.path().into()), &worker);
        chat.update(view, |chat, _| chat.thread.use_program(program));
        view.simulate_resize(size(px(448.), px(484.)));
        view.simulate_input("test prompt");
        view.simulate_keystrokes("enter");
        wait(&chat, view, |chat| {
            chat.thread.request_id().is_some() || !chat.thread.busy()
        });
        assert_eq!(
            chat.read_with(view, |chat, _| chat.thread.state().label()),
            "Waiting"
        );
        let panel = view.debug_bounds("request").unwrap();
        assert!(panel.bottom() <= view.debug_bounds("composer").unwrap().top());
        assert!(view.debug_bounds("stop").unwrap().bottom() <= px(484.));
        if matches!(button, "allow" | "deny") {
            release_over_replacement(&chat, view, button);
        }
        if button == "question" {
            click(view, "allow");
            assert!(view.debug_bounds("request").is_some());
            click(view, "choice-0-0");
            click(view, "allow");
        } else {
            click(view, button)
        }
        wait(&chat, view, |chat| chat.thread.agent().is_none());
        let sent = fs::read_to_string(project.path().join("received")).unwrap();
        let actual = claude::parse_host_line(&sent).unwrap().command;
        if button == "deny" {
            assert!(matches!(
                actual,
                Command::Answer {
                    decision: Decision::Deny { .. },
                    ..
                }
            ));
        } else {
            assert_eq!(actual, expected.unwrap());
        }
        assert!(view.debug_bounds("request").is_none());
        assert!(view.debug_bounds("send").is_some());
        assert_eq!(
            chat.read_with(view, |chat, _| chat.thread.state().label()),
            if button == "stop" { "Stopped" } else { "Done" }
        );
    }
}

// Put an earlier request under the pointer, then restore the recorded one
// between press and release. Only the next, complete click may answer it.
fn release_over_replacement(
    chat: &Entity<Chat>,
    view: &mut VisualTestContext,
    button: &'static str,
) {
    use globe_core::session::{Event, RequestId};
    use gpui::MouseButton;

    let replace = |view: &mut VisualTestContext, request| {
        chat.update(view, |chat, cx| {
            chat.thread.desk_with(|thread| {
                let session = &mut thread.record_mut().session;
                let old = session.requests()[0].clone();
                session.apply(Event::RequestWithdrawn { request: old.id });
                session.apply(Event::RequestOpened {
                    request,
                    call: old.call,
                    ask: old.ask,
                });
            });
            cx.notify();
        });
        view.run_until_parked();
    };

    let recorded = chat.read_with(view, |chat, _| chat.thread.request_id().unwrap());
    replace(view, RequestId::new("earlier"));
    let pressed = view.debug_bounds(button).unwrap().center();
    view.simulate_mouse_down(pressed, MouseButton::Left, Modifiers::default());
    replace(view, recorded);
    assert_eq!(pressed, view.debug_bounds(button).unwrap().center());
    view.simulate_mouse_up(pressed, MouseButton::Left, Modifiers::default());
    assert!(view.debug_bounds("request").is_some());
}

mod allowed;
mod background;
mod composer;
mod follow;
mod pictures;
mod readable;
mod replies;
mod typing;
mod worktrees;

#[gpui::test]
fn a_repository_created_later_offers_github_when_the_user_returns(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let project = tempfile::tempdir().unwrap();
    let chat = cx.new(|cx| Chat::new(Record::new(project.path().into()), None, cx));
    let shown = chat.clone();
    let (_, cx) = cx.add_window_view(move |w, cx| Root::new(shown, w, cx));
    cx.run_until_parked();
    assert!(!chat.read_with(cx, |chat, cx| chat.offers("github", cx)));
    fs::create_dir(project.path().join(".git")).unwrap();
    cx.update(|w, cx| chat.update(cx, |chat, cx| chat.focus(w, cx)));
    cx.run_until_parked();
    assert!(chat.read_with(cx, |chat, cx| chat.offers("github", cx)));
}

#[gpui::test]
fn a_chat_builds_its_draft_when_it_is_first_shown(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let project = tempfile::tempdir().unwrap();
    let chat = cx.new(|cx| Chat::new(Record::new(project.path().into()), None, cx));
    chat.read_with(cx, |chat, _| {
        assert!(chat.shown.is_none());
        assert!(chat.untouched());
        assert!(!chat.thread.repository());
    });
    // The checkout is looked up on show, so it isn't stale by then.
    fs::create_dir(project.path().join(".git")).unwrap();
    let shown = chat.clone();
    let (_, cx) = cx.add_window_view(move |w, cx| Root::new(shown, w, cx));
    cx.run_until_parked();
    assert!(chat.read_with(cx, |chat, _| chat.thread.repository()));
    let draft = chat.read_with(cx, |chat, _| chat.draft_field().cloned().unwrap());
    cx.update(|w, cx| chat.update(cx, |chat, cx| chat.draft_focus(w, cx).focus(w, cx)));
    cx.simulate_input("unsent words");
    chat.read_with(cx, |chat, cx| {
        assert_eq!(chat.draft_field(), Some(&draft));
        assert_eq!(draft.read(cx).value(), "unsent words");
        assert!(!chat.untouched());
    });
}
