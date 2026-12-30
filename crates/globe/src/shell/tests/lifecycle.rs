//! What puts a thread in the sidebar, and what takes it out again.
mod side_chat;

use super::{click, drag, finish_slide, pick, setup};
use crate::{
    chat::{Chat, State, Summary},
    history::{History, Record, Visibility, millis},
    shell::{Shell, startup::Startup},
    spaces::{Project, Settings},
    theme::Theme,
};
use globe_core::session::{Command, Event, Outcome};
use globe_engine::engine as remote;
use gpui::{
    Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, px, rgb, size,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

const DAY: u64 = 24 * 60 * 60 * 1000;
const SETTLE: &str = "secondary-shift-s";
const COMMANDS: &str = "secondary-k";
const CLEAR: &str = "secondary-a backspace";

fn window(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, w) = setup(cx);
    w.update(|_, cx| cx.set_reduce_motion(true));
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    (shell, w)
}

fn exchange(prompt: &str) -> [Event; 2] {
    [
        Event::Sent(Command::Prompt(prompt.into())),
        Event::TurnFinished {
            outcome: Outcome::Completed,
        },
    ]
}

fn converse(chat: &Entity<Chat>, w: &mut VisualTestContext) {
    send(chat, "Go", w);
}

fn send(chat: &Entity<Chat>, prompt: &str, w: &mut VisualTestContext) {
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.feed(exchange(prompt).into(), window, cx)
        });
    });
    w.run_until_parked();
}

/// Leaves this many finished threads in the first space, the newest on screen.
fn conversations(shell: &Entity<Shell>, w: &mut VisualTestContext, count: usize) {
    for i in 0..count {
        if i > 0 {
            click(w, "new-thread");
        }
        converse(&selected(shell, w), w);
    }
}

fn selected(shell: &Entity<Shell>, w: &VisualTestContext) -> Entity<Chat> {
    shell.read_with(w, |s, _| {
        let space = &s.spaces[s.active];
        space.threads[space.selected].clone()
    })
}

fn thread_count(shell: &Entity<Shell>, w: &VisualTestContext) -> usize {
    shell.read_with(w, |s, _| s.spaces[s.active].threads.len())
}

fn top(w: &mut VisualTestContext, selector: &'static str) -> Pixels {
    w.debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"))
        .top()
}

/// A saved project that a test can close and open again.
struct Saved {
    storage: tempfile::TempDir,
    project: tempfile::TempDir,
}

impl Saved {
    fn new() -> Self {
        Self {
            storage: tempfile::tempdir().unwrap(),
            project: tempfile::tempdir().unwrap(),
        }
    }

    fn root(&self) -> PathBuf {
        self.project.path().canonicalize().unwrap()
    }

    fn history(&self) -> History {
        History::new(self.storage.path().into())
    }

    fn record(&self, title: &str, age: u64) -> Record {
        let mut record = Record::new(self.root());
        record.title = title.into();
        for event in exchange("Go") {
            record.session.apply(event);
        }
        record.updated_ms = millis(SystemTime::now()) - age;
        record
    }

    /// Opens the project and waits for its threads.
    fn open(&self, shell: &Entity<Shell>, w: &mut VisualTestContext) {
        self.open_on(None, shell, w);
    }

    /// Opens the project on the thread that was on screen last.
    fn open_on(&self, last: Option<&Record>, shell: &Entity<Shell>, w: &mut VisualTestContext) {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                if s.engine.archive().is_none() {
                    s.use_storage(self.storage.path().into(), window, cx);
                }
                s.open_folders(vec![self.root()], window, cx);
                if let Some(last) = last {
                    s.spaces[s.active].project.last_thread = Some(last.id.clone());
                }
            })
        });
        self.sync(shell, w);
        finish_slide(w);
    }

    /// Waits until the worker has done everything asked of it so far.
    fn sync(&self, shell: &Entity<Shell>, w: &mut VisualTestContext) {
        // Over a link, the engine has heard the window first.
        shell.read_with(w, |s, _| s.engine.sync());
        let last = shell.read_with(w, |s, _| {
            s.engine.archive().unwrap().load("/none".into(), None)
        });
        last.recv_blocking().unwrap().unwrap();
        w.run_until_parked();
    }

    /// Closes the project and opens it again from disk.
    fn reopen(&self, shell: &Entity<Shell>, w: &mut VisualTestContext) {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let space = s.spaces[s.active].id();
                s.remove(space, window, cx);
            });
        });
        w.run_until_parked();
        // Nobody can open it again before the engine has let go of it.
        self.sync(shell, w);
        self.open(shell, w);
    }

    fn drafts(&self) -> Vec<String> {
        let records = self.history().load(&self.root()).unwrap();
        records.into_iter().map(|record| record.draft).collect()
    }
}

fn titles(shell: &Entity<Shell>, w: &VisualTestContext, keep: fn(&Summary) -> bool) -> Vec<String> {
    shell.read_with(w, |s, cx| {
        let mut titles: Vec<_> = s.spaces[s.active]
            .threads
            .iter()
            .map(|thread| thread.read(cx).summary())
            .filter(|chat| !chat.vacant && keep(chat))
            .map(|chat| chat.title.into_owned())
            .collect();
        titles.sort();
        titles
    })
}

#[gpui::test]
fn choosing_a_model_does_not_leave_an_empty_thread_behind(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 1);
    for _ in 0..3 {
        click(w, "new-thread");
        click(w, "choose-model");
        // The panel is still open when the next line presses New thread's shortcut.
        click(w, "model-opus");
        let picked = selected(&shell, w);
        w.dispatch_action(crate::shell::NewThread);
        assert_eq!(selected(&shell, w), picked);
        assert!(w.debug_bounds("model-picker").is_none());
        assert!(w.debug_bounds("thread-0").is_none());
        // Pressing it again keeps the model that was just chosen.
        let chosen = selected(&shell, w);
        click(w, "new-thread");
        assert_eq!(selected(&shell, w), chosen);
        assert!(!chosen.read_with(w, |chat, _| chat.untouched()));
        click(w, "thread-1");
        assert_eq!(thread_count(&shell, w), 1);
    }
    // The next new thread starts from the space default again.
    click(w, "new-thread");
    assert!(selected(&shell, w).read_with(w, |chat, _| chat.untouched()));
    // Choosing permissions keeps the thread, while another new thread starts on Manual.
    click(w, "choose-permissions");
    w.dispatch_action(crate::shell::NewThread);
    assert!(w.debug_bounds("permissions-menu").is_none());
    click(w, "choose-permissions");
    click(w, "permissions-bypass");
    assert!(!selected(&shell, w).read_with(w, |chat, _| chat.untouched()));
    click(w, "thread-1");
    assert_eq!(thread_count(&shell, w), 2);
    click(w, "new-thread");
    assert!(selected(&shell, w).read_with(w, |chat, _| chat.untouched()));
}

#[gpui::test]
fn a_new_thread_with_real_state_stays_when_the_user_leaves(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 1);
    click(w, "new-thread");
    pick(w, "pin");
    click(w, "thread-1");
    click(w, "new-thread");
    pick(w, "rename");
    w.simulate_input("Named");
    click(w, "rename-save");
    click(w, "thread-2");
    assert_eq!(thread_count(&shell, w), 3);
    assert_eq!(titles(&shell, w, |_| true), ["Go", "Named", "New thread"]);
    // Only unsent text gets the highlight.
    assert!(w.debug_bounds("draft-threads").is_none());
}

#[gpui::test]
fn a_draft_leads_the_list_with_a_highlight_until_it_is_cleared(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 2);
    pick(w, "pin");
    click(w, "new-thread");
    assert!(w.debug_bounds("thread-0").is_none());
    w.simulate_input("Fix the login redirect");
    w.run_until_parked();
    click(w, "thread-1");

    let order = ["draft-threads", "thread-0", "pinned-threads", "thread-1"];
    let tops = order.map(|id| top(w, id));
    assert!(tops.is_sorted(), "{tops:?}");
    let row = w.debug_bounds("thread-0").unwrap();
    let line = w.debug_bounds("draft-line-0").unwrap();
    assert_eq!(line.bottom(), row.bottom());
    let orange = rgb(crate::chat::color(State::Draft));
    let painted = w.update(|window, _| {
        let line = line.scale(window.scale_factor());
        window
            .painted_quads()
            .into_iter()
            .any(|quad| quad.bounds == line && quad.background.as_solid() == Some(orange.into()))
    });
    assert!(painted);
    assert!(w.debug_bounds("draft-line-1").is_none());
    assert_eq!(
        titles(&shell, w, |chat| chat.drafted),
        ["Fix the login redirect"]
    );

    click(w, "thread-0");
    w.simulate_keystrokes(CLEAR);
    w.run_until_parked();
    assert!(w.debug_bounds("draft-threads").is_none());
    assert!(w.debug_bounds("thread-0").is_none());
    click(w, "thread-1");
    assert_eq!(thread_count(&shell, w), 2);
}

#[gpui::test]
fn sending_a_draft_moves_it_out_of_the_drafts(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.simulate_input("Go");
    w.run_until_parked();
    assert!(w.debug_bounds("draft-line-0").is_some());
    converse(&selected(&shell, w), w);
    assert!(w.debug_bounds("draft-line-0").is_none());
    assert!(w.debug_bounds("thread-0").is_some());
    selected(&shell, w).read_with(w, |chat, _| {
        assert!(!chat.summary().drafted);
        assert_eq!(chat.summary().title, "Go");
    });
}

#[gpui::test]
fn a_draft_survives_a_restart(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    w.simulate_input("Fix the login");
    w.executor().advance_clock(Duration::from_secs(1));
    w.run_until_parked();
    saved.sync(&shell, w);
    assert_eq!(saved.drafts(), ["Fix the login"]);

    // Closing the space does not wait for the pause.
    w.simulate_input(" redirect");
    saved.reopen(&shell, w);
    assert_eq!(saved.drafts(), ["Fix the login redirect"]);
    assert_eq!(
        titles(&shell, w, |chat| chat.drafted),
        ["Fix the login redirect"]
    );
    assert!(w.debug_bounds("draft-line-0").is_some());

    // The composer has the text again, and sending it clears the file.
    w.simulate_input(" now");
    w.run_until_parked();
    assert_eq!(
        titles(&shell, w, |chat| chat.drafted),
        ["Fix the login redirect now"]
    );
    send(&selected(&shell, w), "Fix the login redirect now", w);
    saved.reopen(&shell, w);
    assert_eq!(saved.drafts(), [""]);
    assert_eq!(titles(&shell, w, |chat| chat.drafted), Vec::<String>::new());
    assert_eq!(titles(&shell, w, |_| true), ["Fix the login redirect now"]);
}

#[gpui::test]
fn unsent_text_in_a_thread_with_replies_survives_a_restart(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    saved.history().save(&saved.record("Real", DAY)).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    let composer = |shell: &Entity<Shell>, w: &VisualTestContext| {
        selected(shell, w).read_with(w, |chat, cx| chat.draft_text(cx).unwrap())
    };
    w.simulate_input("Next, the tests");
    w.executor().advance_clock(Duration::from_secs(1));
    w.run_until_parked();
    saved.sync(&shell, w);
    assert_eq!(saved.drafts(), ["Next, the tests"]);

    saved.reopen(&shell, w);
    assert_eq!(composer(&shell, w), "Next, the tests");
    // It is no new thread, so the list doesn't call it a draft.
    assert_eq!(titles(&shell, w, |chat| chat.drafted), Vec::<String>::new());

    // Sending other words, as a phone can, leaves these alone.
    converse(&selected(&shell, w), w);
    saved.reopen(&shell, w);
    assert_eq!(composer(&shell, w), "Next, the tests");

    w.simulate_keystrokes(CLEAR);
    w.simulate_input("Go");
    converse(&selected(&shell, w), w);
    assert_eq!(composer(&shell, w), "");
    saved.reopen(&shell, w);
    assert_eq!(composer(&shell, w), "");
    assert_eq!(saved.drafts(), [""]);
}

#[gpui::test]
fn a_cleared_draft_does_not_come_back(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    w.simulate_input("Never mind");
    w.executor().advance_clock(Duration::from_secs(1));
    w.simulate_keystrokes(CLEAR);
    saved.reopen(&shell, w);
    assert_eq!(saved.drafts(), [""]);
    assert_eq!(titles(&shell, w, |_| true), Vec::<String>::new());
}

#[gpui::test]
fn empty_threads_from_earlier_versions_stay_out_of_the_list(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let history = saved.history();
    for _ in 0..3 {
        // What changing the model of a new thread used to leave behind.
        let mut leftover = Record::new(saved.root());
        leftover.model = Some(Default::default());
        history.save(&leftover).unwrap();
    }
    history.save(&saved.record("Real", DAY)).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    assert_eq!(thread_count(&shell, w), 1);
    assert_eq!(titles(&shell, w, |_| true), ["Real"]);
}

#[gpui::test]
fn settling_opens_the_next_thread_and_a_message_reopens_it(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 3);
    let [middle, oldest] =
        shell.read_with(w, |s, _| [1, 2].map(|i| s.spaces[0].threads[i].clone()));
    click(w, "thread-1");
    assert!(w.debug_bounds("settled").is_none());

    pick(w, "settle");
    assert!(middle.read_with(w, |chat, _| chat.summary().settled));
    assert_eq!(selected(&shell, w), oldest);
    assert!(w.debug_bounds("settled").is_some());
    assert!(w.debug_bounds("thread-1").is_none());

    click(w, "settled");
    assert!(top(w, "thread-1") > top(w, "settled"));
    click(w, "thread-1");
    // Folding the section keeps the thread on screen in the list.
    click(w, "settled");
    assert!(w.debug_bounds("thread-1").is_some());
    assert!(w.debug_bounds("settled-note").is_some());
    assert!(!middle.read_with(w, |chat, cx| chat.offers("pin", cx)));
    assert!(w.debug_bounds("composer").is_some());

    converse(&middle, w);
    assert!(middle.read_with(w, |chat, _| chat.summary().open()));
    assert!(w.debug_bounds("settled").is_none());
    assert!(w.debug_bounds("settled-note").is_none());
}

#[gpui::test]
fn settling_the_last_thread_leaves_an_empty_one(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 1);
    w.simulate_keystrokes(SETTLE);
    w.run_until_parked();
    assert!(selected(&shell, w).read_with(w, |chat, _| chat.untouched()));
    assert_eq!(titles(&shell, w, |chat| chat.settled), ["Go"]);
    // Nothing to settle in an empty thread.
    w.simulate_keystrokes(SETTLE);
    assert!(!selected(&shell, w).read_with(w, |chat, cx| chat.offers("settle", cx)));
    assert_eq!(thread_count(&shell, w), 2);

    w.simulate_keystrokes(COMMANDS);
    w.simulate_input("Go");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(selected(&shell, w).read_with(w, |chat, _| chat.summary().settled));
    w.simulate_keystrokes(COMMANDS);
    w.simulate_input("Reopen thread");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(selected(&shell, w).read_with(w, |chat, _| chat.summary().open()));
}

#[gpui::test]
fn a_right_click_settles_a_thread_without_opening_it(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 2);
    let open = selected(&shell, w);
    let menu = |w: &mut VisualTestContext, keys: &str| {
        let row = w.debug_bounds("thread-1").unwrap().center();
        w.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
        w.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
        w.run_until_parked();
        assert!(w.debug_bounds("thread-menu").is_some());
        w.simulate_keystrokes(keys);
        w.run_until_parked();
    };
    // Settle stays at the end, below the other organization actions.
    menu(w, "up enter");
    assert_eq!(titles(&shell, w, |chat| chat.settled).len(), 1);
    assert_eq!(selected(&shell, w), open);
    click(w, "settled");
    menu(w, "down enter");
    assert_eq!(titles(&shell, w, |chat| chat.settled).len(), 0);
    assert_eq!(selected(&shell, w), open);
}

#[gpui::test]
fn settling_a_pane_takes_it_out_of_its_group(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 2);
    drag(w, "thread-0", "thread-1");
    assert!(w.debug_bounds("thread-group").is_some());
    let settled = selected(&shell, w);
    w.simulate_keystrokes(SETTLE);
    w.run_until_parked();
    assert!(settled.read_with(w, |chat, _| chat.summary().settled));
    assert!(w.debug_bounds("thread-group").is_none());
    assert_ne!(selected(&shell, w), settled);
    // A settled thread cannot be dragged into a group.
    click(w, "settled");
    let start = w.debug_bounds("thread-0").unwrap().center();
    let end = w.debug_bounds("thread-1").unwrap().center();
    w.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    w.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    assert!(w.debug_bounds("thread-drag").is_none());
    w.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    assert!(w.debug_bounds("thread-group").is_none());
}

#[gpui::test]
fn a_week_without_activity_settles_a_thread(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let history = saved.history();
    let mut pinned = saved.record("Pinned", 30 * DAY);
    pinned.pinned = true;
    let mut unsent = Record::new(saved.root());
    unsent.draft = "Old draft".into();
    unsent.updated_ms = 1;
    for record in [
        &saved.record("Old", 8 * DAY),
        &saved.record("Older", 90 * DAY),
        &saved.record("Recent", 6 * DAY),
        &pinned,
        &unsent,
    ] {
        history.save(record).unwrap();
    }
    // Globe opens the thread that was on screen, whatever its age.
    let last = saved.record("On screen", 8 * DAY);
    history.save(&last).unwrap();
    let (shell, w) = window(cx);
    saved.open_on(Some(&last), &shell, w);
    assert_eq!(titles(&shell, w, |chat| chat.settled), ["Old", "Older"]);
    assert_eq!(
        titles(&shell, w, |chat| chat.open()),
        ["Old draft", "On screen", "Pinned", "Recent"]
    );

    // Leaving it settles that one as well.
    click(w, "new-thread");
    click(w, "finder-1");
    assert_eq!(
        titles(&shell, w, |chat| chat.settled),
        ["Old", "Older", "On screen"]
    );

    // Globe looks again every hour, without the user opening anything.
    let pinned = shell.read_with(w, |s, cx| {
        let threads = &s.spaces[s.active].threads;
        let pinned = threads.iter().find(|t| t.read(cx).summary().pinned);
        pinned.unwrap().clone()
    });
    pinned.update(w, |chat, cx| chat.toggle_pin(cx));
    w.run_until_parked();
    assert!(pinned.read_with(w, |chat, _| chat.summary().open()));
    w.executor().advance_clock(Duration::from_secs(60 * 60));
    w.run_until_parked();
    assert!(pinned.read_with(w, |chat, _| chat.summary().settled));
}

/// An empty thread is there until the list is read. It is on what the space says too,
/// and that is nothing the user did.
#[gpui::test]
fn a_space_that_plans_first_opens_on_a_saved_thread(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    saved.history().save(&saved.record("Last", DAY)).unwrap();
    let (shell, w) = window(cx);
    shell.update(w, |shell, _| {
        let mut project = shell.spaces[0].project.clone();
        project.root = saved.root();
        project.profile.permissions = globe_core::runtime::Permissions::Plan;
        shell.removed.push(project);
    });
    saved.open(&shell, w);
    let open = selected(&shell, w);
    assert_eq!(
        open.read_with(w, |chat, _| chat.summary().title.into_owned()),
        "Last"
    );
}

#[gpui::test]
fn an_unused_thread_with_a_worktree_is_set_aside(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let history = saved.history();
    history.save(&saved.record("Real", DAY)).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let unused = Record::new(saved.root()).in_worktree(
        serde_json::from_value(serde_json::json!({
            "branch": "globe/unused", "base": null, "start": "HEAD", "subdir": ""
        }))
        .unwrap(),
    );
    history.save(&unused).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    // It is the newest file, but Globe opens the last real conversation.
    let title = |w: &VisualTestContext| {
        selected(&shell, w).read_with(w, |c, _| c.summary().title.into_owned())
    };
    assert_eq!(title(w), "Real");
    assert_eq!(titles(&shell, w, |chat| chat.settled), ["New thread"]);

    // Its folder is still in reach, and writing in it makes it a draft.
    click(w, "settled");
    click(w, "thread-0");
    assert!(!selected(&shell, w).read_with(w, |chat, cx| chat.offers("settle", cx)));
    w.simulate_input("Use it");
    w.run_until_parked();
    assert_eq!(titles(&shell, w, |chat| chat.drafted), ["Use it"]);
    assert!(w.debug_bounds("settled").is_none());
    w.simulate_keystrokes(CLEAR);
    click(w, "thread-1");
    assert_eq!(titles(&shell, w, |chat| chat.settled), ["New thread"]);
    assert_eq!(thread_count(&shell, w), 2);
}

#[gpui::test]
fn a_reopened_thread_stays_open_after_a_restart(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let history = saved.history();
    history.save(&saved.record("Old", 9 * DAY)).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    history.save(&saved.record("Recent", DAY)).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    let find = |w: &VisualTestContext, title: &str| {
        shell.read_with(w, |s, cx| {
            let threads = &s.spaces[s.active].threads;
            let found = threads.iter().find(|t| t.read(cx).summary().title == title);
            found.unwrap().clone()
        })
    };
    assert_eq!(titles(&shell, w, |chat| chat.settled), ["Old"]);
    find(w, "Old").update(w, |chat, cx| chat.toggle_settled(cx));
    find(w, "Recent").update(w, |chat, cx| chat.toggle_settled(cx));
    w.run_until_parked();
    saved.reopen(&shell, w);
    assert_eq!(titles(&shell, w, |chat| chat.settled), ["Recent"]);
    assert_eq!(titles(&shell, w, |chat| chat.open()), ["Old"]);
}

#[gpui::test]
fn the_name_opens_a_menu_and_escape_returns_to_the_draft(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 1);
    click(w, "thread-name");
    w.run_until_parked();
    for line in ["pin", "rename", "run", "settle"] {
        assert!(w.debug_bounds(line).is_some(), "{line}");
    }
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("name-menu").is_none());
    w.simulate_input("Next");
    let draft = selected(&shell, w).read_with(w, |chat, cx| chat.draft_text(cx));
    assert_eq!(draft.as_deref(), Some("Next"));
}

#[gpui::test]
fn the_title_keeps_its_room_in_a_narrow_pane(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 3);
    drag(w, "thread-0", "thread-1");
    drag(w, "thread-2", "thread-1");
    let pane = w.debug_bounds("thread-pane-0").unwrap();
    assert!(pane.size.width < px(430.));
    assert!(w.debug_bounds("thread-title").unwrap().size.width >= px(90.));
}

#[gpui::test]
fn leaving_right_after_clearing_a_draft_forgets_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    saved.history().save(&saved.record("Real", DAY)).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    click(w, "new-thread");
    click(w, "finder-1");
    w.simulate_input("Never mind");
    w.executor().advance_clock(Duration::from_secs(1));
    w.simulate_keystrokes(CLEAR);
    click(w, "thread-1");
    assert_eq!(thread_count(&shell, w), 1);
    saved.reopen(&shell, w);
    assert_eq!(titles(&shell, w, |_| true), ["Real"]);
}

#[gpui::test]
fn a_saved_snooze_stays_folded_on_launch_and_a_failure_wakes_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let mut snoozed = saved.record("Later", 8 * DAY);
    snoozed.visibility = Visibility::Snoozed {
        until_ms: Some(millis(SystemTime::now()) + DAY),
    };
    let mut archived = saved.record("Out of sight", 0);
    archived.visibility = Visibility::Archived;
    let active = saved.record("Here", 1_000);
    for record in [&snoozed, &archived, &active] {
        saved.history().save(record).unwrap();
    }
    let (shell, w) = window(cx);
    saved.open_on(Some(&snoozed), &shell, w);
    assert_eq!(
        selected(&shell, w).read_with(w, |chat, _| chat.summary().title),
        "Here"
    );
    assert!(w.debug_bounds("snoozed").is_some());
    assert!(w.debug_bounds("settled").is_none());
    assert!(w.debug_bounds("thread-0").is_none());
    assert!(w.debug_bounds("thread-2").is_none());
    click(w, "snoozed");
    click(w, "thread-2");
    let later = selected(&shell, w);
    super::safety::wait_for(w, "live-prompt");
    w.update(|window, cx| {
        later.update(cx, |chat, cx| {
            chat.receive(
                std::iter::once(globe_core::runtime::Update::Error(
                    "Provider unavailable".into(),
                )),
                window,
                cx,
            )
        });
    });
    w.run_until_parked();
    assert!(later.read_with(w, |chat, _| chat.summary().open()));
    assert!(w.debug_bounds("snoozed").is_none());
}

#[gpui::test]
fn globe_does_not_open_on_a_settled_thread(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let mut put_away = saved.record("Put away", 0);
    put_away.settled = true;
    let current = saved.record("Current", 1000);
    for record in [&put_away, &current] {
        saved.history().save(record).unwrap();
    }
    let (shell, w) = window(cx);
    saved.open_on(Some(&put_away), &shell, w);
    let title = selected(&shell, w).read_with(w, |chat, _| chat.summary().title.into_owned());
    assert_eq!(title, "Current");
}

#[gpui::test]
fn a_settled_draft_loses_its_highlight_until_it_is_edited(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.simulate_input("Later");
    w.run_until_parked();
    assert!(w.debug_bounds("draft-line-0").is_some());
    let put_away = |w: &mut VisualTestContext| {
        pick(w, "settle");
        assert!(selected(&shell, w).read_with(w, |chat, _| chat.summary().vacant));
        assert_eq!(titles(&shell, w, |chat| chat.settled), ["Later"]);
        w.simulate_keystrokes(COMMANDS);
        w.simulate_input("Later");
        w.simulate_keystrokes("enter");
        w.run_until_parked();
        // Looking at it leaves it settled.
        assert!(w.debug_bounds("thread-0").is_some());
        assert!(w.debug_bounds("draft-line-0").is_none());
        assert!(w.debug_bounds("settled-note").is_some());
    };
    put_away(w);
    pick(w, "settle");
    assert!(w.debug_bounds("draft-line-0").is_some());
    assert_eq!(titles(&shell, w, |chat| chat.drafted), ["Later"]);

    put_away(w);
    w.simulate_input(" on");
    w.run_until_parked();
    assert_eq!(titles(&shell, w, |chat| chat.drafted), ["Later on"]);

    // Clearing one in a single step leaves an empty new thread, not a settled one.
    pick(w, "settle");
    click(w, "undo");
    pick(w, "settle");
    w.simulate_keystrokes(COMMANDS);
    w.simulate_input("Later on");
    w.simulate_keystrokes("enter");
    w.simulate_keystrokes(CLEAR);
    w.run_until_parked();
    let cleared = selected(&shell, w);
    assert!(cleared.read_with(w, |chat, _| chat.summary().vacant
        && !chat.summary().settled));
    assert!(w.debug_bounds("settled-note").is_none());
}

#[gpui::test]
fn an_empty_thread_in_a_group_has_a_row(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    conversations(&shell, w, 1);
    click(w, "new-thread");
    let stands_in = |w: &VisualTestContext| shell.read_with(w, |s, cx| s.on_new_thread(0, cx));
    assert!(stands_in(w));
    let other = shell.read_with(w, |s, _| s.spaces[0].threads[1].entity_id());
    w.update(|window, cx| shell.update(cx, |s, cx| s.split_with_current(other, window, cx)));
    w.run_until_parked();
    assert!(w.debug_bounds("thread-0").is_some());
    click(w, "thread-0");
    assert!(!stands_in(w));
    // Leaving the group empties the list of it again.
    click(w, "detach-thread-1");
    assert_eq!(thread_count(&shell, w), 1);
}

#[gpui::test]
fn a_thread_another_client_starts_appears_in_the_sidebar(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("project")).unwrap();
    let root = dir.path().join("project").canonicalize().unwrap();
    let preferences = dir.path().join("spaces.json");
    Settings {
        projects: vec![Project {
            root,
            theme: Theme::for_space(0),
            profile: Default::default(),
            last_thread: None,
            groups: Default::default(),
            snoozed: Default::default(),
            used_ms: 0,
            instructions: None,
        }],
        ..Default::default()
    }
    .save(&preferences)
    .unwrap();
    let program = dir.path().join("replay");
    globe_testing::script(&program, "#!/bin/sh\nread -r line\nread -r line\n");
    let (shell, w) =
        cx.add_window_view(|w, cx| Shell::new(Startup::begin(Some(preferences)), w, cx));
    w.run_until_parked();
    assert!(w.debug_bounds("thread-0").is_none());

    let engine = shell.read_with(w, |s, _| s.engine.clone());
    engine.use_program(program);
    let space = engine.watch_threads().spaces[0].id();
    let settings = remote::Settings {
        model: Default::default(),
        effort: None,
        permissions: Default::default(),
    };
    // Busy until the saved threads of the space are read.
    let deadline = Instant::now() + Duration::from_secs(30);
    let started = loop {
        let pending = engine.start_thread("phone", &space, "From a phone", settings.clone());
        match pending.recv_blocking().unwrap() {
            Ok(remote::Accepted::ThreadStarted(id)) => break id,
            answer => assert_eq!(answer, Err(remote::Rejection::Busy)),
        }
        assert!(Instant::now() < deadline, "the space never loaded");
        std::thread::sleep(Duration::from_millis(10));
        w.run_until_parked();
    };
    w.run_until_parked();
    assert!(w.debug_bounds("thread-0").is_some());
    shell.read_with(w, |s, cx| {
        let space = &s.spaces[0];
        assert_eq!(space.threads[0].read(cx).id(), started);
        assert_eq!(space.threads[0].read(cx).summary().title, "From a phone");
        // What was on screen stays there, with its composer untouched.
        assert_eq!(space.selected, 1);
    });
}

#[gpui::test]
fn citing_a_reply_appends_to_the_draft_and_does_not_start_a_turn(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let mut record = saved.record("Fix the login", DAY);
    record.session.import_exchange(
        "What changed?".into(),
        "The login works.\nTests passed.".into(),
    );
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    super::safety::wait_for(w, "live-answer");
    w.simulate_input("Please explain");
    let pos = w.debug_bounds("live-answer").unwrap().center();
    w.simulate_mouse_down(pos, MouseButton::Right, Modifiers::default());
    w.simulate_mouse_up(pos, MouseButton::Right, Modifiers::default());
    w.run_until_parked();
    w.simulate_keystrokes("down down enter");
    w.run_until_parked();
    selected(&shell, w).read_with(w, |chat, cx| {
        assert_eq!(
            chat.draft_text(cx).unwrap().as_str(),
            "Please explain\n\n> The login works.\n> Tests passed.\n"
        );
        assert!(!chat.summary().at_work);
    });
}

#[gpui::test]
fn a_fork_from_the_reply_menu_keeps_the_reply_and_the_parents_draft(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let mut record = saved.record("Fix the login", DAY);
    record
        .session
        .import_exchange("What changed?".into(), "The login works.".into());
    for event in exchange("Later prompt") {
        record.session.apply(event);
    }
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    super::safety::wait_for(w, "live-answer");
    let parent = selected(&shell, w);
    w.simulate_input("Keep this draft");
    let pos = w.debug_bounds("live-answer").unwrap().center();
    w.simulate_mouse_down(pos, MouseButton::Right, Modifiers::default());
    w.simulate_mouse_up(pos, MouseButton::Right, Modifiers::default());
    w.run_until_parked();
    // Copy, Cite, Fork.
    w.simulate_keystrokes("down down down enter");
    super::safety::wait_for(w, "begun-bar");
    let fork = selected(&shell, w);
    assert_ne!(parent, fork);
    fork.read_with(w, |chat, cx| {
        assert_eq!(chat.turns().len(), 2);
        assert_eq!(chat.typed(cx), "");
        assert_eq!(chat.parent_id().as_deref(), Some(record.id.as_str()));
    });
    click(w, "open-parent");
    w.run_until_parked();
    assert_eq!(selected(&shell, w), parent);
    parent.read_with(w, |chat, cx| {
        assert_eq!(chat.turns().len(), 3);
        assert_eq!(chat.typed(cx), "Keep this draft");
    });
}

#[gpui::test]
fn fork_command_and_palette_open_distinct_threads_without_sending(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let mut record = saved.record("Original", DAY);
    record
        .session
        .import_exchange("Check the servers".into(), "Ready.".into());
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    shell.read_with(w, |s, _| s.engine.set_thread_groups_enabled(true));
    super::safety::wait_for(w, "live-answer");
    let parent = selected(&shell, w);
    w.simulate_input("/fork");
    w.simulate_keystrokes("escape enter");
    super::safety::wait_for(w, "begun-bar");
    let first = selected(&shell, w);
    assert_ne!(parent, first);
    first.read_with(w, |chat, cx| {
        assert_eq!(chat.turns().len(), 2);
        assert_eq!(chat.typed(cx), "");
    });
    click(w, "open-parent");
    w.run_until_parked();
    assert_eq!(selected(&shell, w), parent);
    w.simulate_keystrokes(COMMANDS);
    w.simulate_input("Fork from last reply");
    w.simulate_keystrokes("enter");
    super::safety::wait_for(w, "begun-bar");
    let second = selected(&shell, w);
    assert_ne!(first, second);
    assert_ne!(parent, second);
    assert_eq!(thread_count(&shell, w), 3);
    let topic = parent.read_with(w, |chat, _| chat.summary().group.unwrap());
    assert_eq!(topic.name, "Original");
    for chat in [parent, first, second] {
        chat.read_with(w, |chat, cx| {
            assert_eq!(chat.summary().group.as_ref(), Some(&topic));
            assert_eq!(chat.turns().len(), 2);
            assert!(!chat.summary().at_work);
            assert_eq!(chat.typed(cx), "");
        });
    }
}

#[gpui::test]
fn the_menu_of_a_prompt_writes_it_again_or_begins_a_new_thread_there(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let mut record = saved.record("Fix the login", DAY);
    for event in exchange("And the logout") {
        record.session.apply(event);
    }
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    // Over a link, the transcript comes a moment later.
    super::safety::wait_for(w, "live-prompt");
    let old = selected(&shell, w);
    let draft = |chat: &Entity<Chat>, w: &VisualTestContext| {
        chat.read_with(w, |chat, cx| chat.draft_text(cx).unwrap())
    };
    let menu = |w: &mut VisualTestContext, keys: &str| {
        let prompt = w.debug_bounds("live-prompt").unwrap().center();
        w.simulate_mouse_down(prompt, MouseButton::Right, Modifiers::default());
        w.simulate_mouse_up(prompt, MouseButton::Right, Modifiers::default());
        w.run_until_parked();
        w.simulate_keystrokes(keys);
        w.run_until_parked();
    };
    // Copy message, Use again, New thread from here.
    menu(w, "down down enter");
    assert_eq!(draft(&old, w), "And the logout");
    w.simulate_keystrokes(CLEAR);
    menu(w, "down down down enter");
    let deadline = Instant::now() + Duration::from_secs(30);
    while thread_count(&shell, w) < 2 {
        assert!(Instant::now() < deadline, "no new thread");
        std::thread::sleep(Duration::from_millis(5));
        w.run_until_parked();
    }
    let new = selected(&shell, w);
    assert_ne!(new, old);
    assert_eq!(draft(&new, w), "And the logout");
    assert_eq!(draft(&old, w), "");
    let all = titles(&shell, w, |_| true);
    assert_eq!(all, ["And the logout", "Fix the login"]);
    let turns = |chat: &Entity<Chat>, w: &VisualTestContext| {
        shell.read_with(w, |s, cx| {
            let thread = s.engine.thread(chat.read(cx).id()).unwrap();
            thread.read(|t| t.record().session.turns().len())
        })
    };
    assert_eq!((turns(&old, w), turns(&new, w)), (2, 1));
    // The words are the ones to change.
    w.simulate_input(" too");
    assert_eq!(draft(&new, w), "And the logout too");

    // Both know where it came from.
    assert!(w.debug_bounds("begun-bar").is_some());
    click(w, "open-parent");
    w.run_until_parked();
    assert_eq!(selected(&shell, w), old);
    assert!(w.debug_bounds("begun-bar").is_none());
    // Once one of them is in the project, the others go together, and come back so.
    let id = new.read_with(w, |chat, _| chat.id().to_owned());
    shell.update(w, |shell, cx| shell.settle_all(&[id], cx));
    w.run_until_parked();
    assert!(new.read_with(w, |chat, _| chat.summary().settled));
    click(w, "undo");
    w.run_until_parked();
    assert!(!new.read_with(w, |chat, _| chat.summary().settled));
}

#[gpui::test]
fn the_same_terminal_and_unsent_prompt_follow_a_popout(cx: &mut TestAppContext) {
    use crate::{chat::tests::wait_for, shell::PopOutThread};
    let profile = tempfile::tempdir().unwrap();
    let (shell, main) = super::first_run::open(cx, profile.path(), "Only here");
    let path = profile.path().join("Only here");
    shell.update(main, |shell, _| shell.popouts.enabled = true);
    main.simulate_input("draft");
    click(main, "terminal");
    wait_for(main, "shell tab", |w| {
        w.debug_bounds("terminal-tab-1").is_some()
    });
    let enter = |w: &mut VisualTestContext, text: &str| {
        w.simulate_input(text);
        w.simulate_keystrokes("enter");
    };
    enter(main, "marker=before; printf %s $marker > started");
    wait_for(main, "shell running", |_| path.join("started").is_file());
    main.dispatch_action(PopOutThread);
    main.run_until_parked();
    let here = main.update(|w, _| w.window_handle());
    let other = main.cx.windows().into_iter().find(|w| *w != here).unwrap();
    let mut popout = VisualTestContext::from_window(other, &main.cx);
    assert!(popout.debug_bounds("terminal-tab-1").is_some());
    enter(
        &mut popout,
        "marker=$marker-during; printf %s $marker > moved",
    );
    wait_for(&mut popout, "detached shell", |_| {
        path.join("moved").is_file()
    });
    click(main, "bring-thread-back");
    main.run_until_parked();
    // Redirection creates the file before printf writes to it.
    enter(main, "printf %s $marker-after > result && : > finished");
    wait_for(main, "returned shell", |_| path.join("finished").is_file());
    assert_eq!(
        std::fs::read_to_string(path.join("result")).unwrap(),
        "before-during-after"
    );
    click(main, "tool-back");
    main.run_until_parked();
    assert_eq!(
        super::safety::selected(&shell, main).read_with(main, |chat, cx| chat.typed(cx)),
        "draft"
    );
}
