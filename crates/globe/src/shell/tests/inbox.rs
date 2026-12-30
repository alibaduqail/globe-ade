//! The inbox mustn't visit a chat to find out what its row should say.
use super::{add_project, click, setup};
use crate::{
    chat::Chat,
    history::{History, Listing, Record, Visibility, millis},
    shell::{Shell, Startup},
    spaces::Settings,
    work::{Part, count},
};
use globe_core::session::{Ask, BlockId, BlockKind, Command, Event, Outcome};
use gpui::{
    AppContext, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size,
};
use std::time::SystemTime;

fn window(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1180.), px(840.)));
    w.update(|_, cx| cx.set_reduce_motion(true));
    w.run_until_parked();
    add_project(w);
    shell.update(w, |s, cx| {
        for (space, name) in s.spaces.iter_mut().zip(["Bakery", "Harbor"]) {
            space.project.profile.name = name.into();
        }
        cx.notify();
    });
    (shell, w)
}

fn records(
    shell: &Entity<Shell>,
    w: &VisualTestContext,
    space: usize,
    count: usize,
) -> Vec<Record> {
    let root = shell.read_with(w, |s, _| s.spaces[space].project.root.clone());
    let now = millis(SystemTime::now());
    (0..count)
        .map(|i| {
            let mut record = Record::new(root.clone());
            record.title = format!("Reply {i}");
            record
                .session
                .import_exchange("Prompt".into(), "Answer".into());
            record.updated_ms = now - i as u64 * 60_000;
            record
        })
        .collect()
}

fn unread(record: &mut Record) {
    // Only the metadata is serialized. The transcript lives beside it.
    let mut saved = serde_json::to_value(&*record).unwrap();
    saved["unread"] = true.into();
    let mut restored: Record = serde_json::from_value(saved).unwrap();
    restored.session = std::mem::take(&mut record.session);
    *record = restored;
}

fn list(shell: &Entity<Shell>, w: &mut VisualTestContext, space: usize, records: Vec<Record>) {
    let listing = Listing {
        records,
        ..Default::default()
    };
    w.update(|window, cx| shell.update(cx, |s, cx| s.list_threads(space, Ok(listing), window, cx)));
    w.run_until_parked();
}

fn current(shell: &Entity<Shell>, w: &VisualTestContext) -> Entity<Chat> {
    shell.read_with(w, |s, _| {
        let home = &s.spaces[s.active];
        home.threads[home.selected].clone()
    })
}

fn feed(chat: &Entity<Chat>, w: &mut VisualTestContext, events: Vec<Event>) {
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    w.run_until_parked();
}

fn prompt() -> Event {
    Event::Sent(Command::Prompt("Go".into()))
}

fn question() -> Vec<Event> {
    vec![
        Event::TurnStarted {
            session: serde_json::from_value("s1".into()).unwrap(),
            model: "model".into(),
            cwd: "/".into(),
        },
        Event::RequestOpened {
            request: serde_json::from_value("r1".into()).unwrap(),
            call: serde_json::from_value("c1".into()).unwrap(),
            ask: Ask::Permission {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                description: Some("Run tests".into()),
                grants: Vec::new(),
                why: Default::default(),
            },
        },
    ]
}

fn failed() -> Event {
    Event::TurnFinished {
        outcome: Outcome::Failed {
            errors: vec!["Out of memory".into()],
        },
    }
}

#[gpui::test]
fn one_list_names_the_project_and_opens_only_the_chosen_chat(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let mut away = records(&shell, w, 0, 4);
    unread(&mut away[0]);
    let mut here = records(&shell, w, 1, 3);
    here[0].updated_ms -= 120_000;
    here[2].settled = true;
    list(&shell, w, 0, away);
    list(&shell, w, 1, here);
    let threads = |i: usize| shell.read_with(w, |s, _| s.spaces[i].threads.clone());
    let (away, here) = (threads(0), threads(1));
    feed(&away[1], w, vec![prompt()]);
    feed(&away[1], w, question());
    feed(&here[1], w, vec![prompt()]);
    feed(&here[1], w, question());
    feed(&away[2], w, vec![prompt(), failed()]);
    feed(&away[3], w, vec![prompt()]);
    assert!(w.debug_bounds("inbox").is_none());
    assert!(w.debug_bounds("thread-0").is_some());
    click(w, "all-projects");
    let order = [
        "inbox-thread-0-1",
        "inbox-thread-1-1",
        "inbox-thread-0-2",
        "inbox-thread-0-3",
        "inbox-thread-0-0",
        "inbox-thread-1-0",
    ];
    let tops = order.map(|row| w.debug_bounds(row).unwrap().top());
    assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "{tops:?}");
    assert!(w.debug_bounds("inbox-thread-1-2").is_none());
    assert!(w.debug_bounds("inbox-snooze-0-1").is_none());
    assert!(w.debug_bounds("inbox-snooze-0-2").is_none());
    assert_eq!(current(&shell, w), here[0]);
    click(w, "inbox-thread-0-2");
    assert_eq!(current(&shell, w), away[2]);
    assert!(!away[2].read_with(w, |chat, _| chat.summary().unread));
    assert!(away[0].read_with(w, |chat, cx| chat.summary().unread
        && chat.draft_text(cx).is_none()));
    w.simulate_keystrokes("secondary-b");
    assert_eq!(current(&shell, w), here[0]);
    for (keys, expected) in [
        ("secondary-alt-a", &away[1]),
        ("secondary-alt-a", &here[1]),
        ("secondary-}", &away[2]),
        ("secondary-}", &away[3]),
        ("secondary-}", &away[0]),
        ("secondary-}", &here[0]),
        ("secondary-}", &away[1]),
        ("secondary-{", &here[0]),
    ] {
        w.simulate_keystrokes(keys);
        w.run_until_parked();
        assert_eq!(&current(&shell, w), expected, "{keys}");
    }
    w.simulate_accessibility_activation();
    w.update(|_, cx| cx.refresh_windows());
    w.run_until_parked();
    let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    for words in [
        "Bakery, Reply 1, Needs you",
        "Harbor, Reply 1, Needs you",
        "Run tests?",
        "Out of memory",
    ] {
        assert!(tree.contains(words), "{words}: {tree}");
    }
    click(w, "all-projects");
    assert!(w.debug_bounds("inbox").is_none());
    assert!(w.debug_bounds("thread-0").is_some());
}

#[gpui::test]
fn equal_names_and_times_stay_distinguishable_across_a_project_switch(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let first_project = shell.update(w, |s, cx| {
        s.spaces[0].project.profile.name = "Harbor".into();
        cx.notify();
        s.spaces[0].project.root < s.spaces[1].project.root
    });
    let mut away = records(&shell, w, 0, 2);
    if away[0].id < away[1].id {
        away.swap(0, 1);
    }
    let mut here = records(&shell, w, 1, 1);
    for record in &mut away {
        record.updated_ms = here[0].updated_ms;
        record.title = "Same name".into();
    }
    here[0].title = "Same name".into();
    list(&shell, w, 0, away);
    list(&shell, w, 1, here);
    click(w, "all-projects");
    let tops = |w: &mut VisualTestContext| {
        ["inbox-thread-0-1", "inbox-thread-0-0", "inbox-thread-1-0"]
            .map(|row| w.debug_bounds(row).unwrap().top())
    };
    let before = tops(w);
    assert!(before[0] < before[1]);
    assert_eq!(before[1] < before[2], first_project);
    click(w, "inbox-thread-0-1");
    assert_eq!(tops(w), before);
    w.simulate_keystrokes("secondary-}");
    assert_eq!(
        current(&shell, w),
        shell.read_with(w, |s, _| s.spaces[0].threads[0].clone())
    );
    w.simulate_accessibility_activation();
    w.update(|_, cx| cx.refresh_windows());
    w.run_until_parked();
    let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    assert!(tree.contains("1 · Harbor, Same name"));
    assert!(tree.contains("2 · Harbor, Same name"));
}

#[gpui::test]
fn snoozing_does_not_read_a_reply_and_attention_wakes_it_even_outside_the_inbox(
    cx: &mut TestAppContext,
) {
    let (shell, w) = window(cx);
    w.simulate_input("Leave this draft alone");
    let draft = current(&shell, w);
    let saved = records(&shell, w, 0, 1);
    list(&shell, w, 0, saved);
    let chat = shell.read_with(w, |s, _| s.spaces[0].threads[0].clone());
    feed(&chat, w, vec![prompt()]);
    click(w, "all-projects");
    click(w, "inbox-snooze-0-0");
    feed(
        &chat,
        w,
        vec![Event::TurnFinished {
            outcome: Outcome::Completed,
        }],
    );
    assert!(w.debug_bounds("inbox-thread-0-0").is_none());
    assert!(w.debug_bounds("inbox-empty").is_some());
    w.simulate_keystrokes("secondary-} secondary-alt-a");
    assert_eq!(current(&shell, w), draft);
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Next thread that needs you");
    w.run_until_parked();
    assert!(w.debug_bounds("palette-empty").is_some());
    w.simulate_keystrokes("escape");
    click(w, "inbox-snoozed");
    assert!(w.debug_bounds("inbox-thread-0-0").is_some());
    click(w, "inbox-snooze-0-0");
    assert!(w.debug_bounds("inbox-snoozed").is_none());
    assert!(chat.read_with(w, |chat, _| chat.summary().unread));
    click(w, "inbox-snooze-0-0");
    click(w, "all-projects");
    feed(&chat, w, vec![prompt()]);
    feed(&chat, w, question());
    click(w, "all-projects");
    assert!(w.debug_bounds("inbox-thread-0-0").is_some());
    assert!(w.debug_bounds("inbox-snoozed").is_none());
    feed(
        &chat,
        w,
        vec![Event::RequestWithdrawn {
            request: serde_json::from_value("r1".into()).unwrap(),
        }],
    );
    click(w, "inbox-snooze-0-0");
    feed(&chat, w, vec![failed()]);
    assert!(w.debug_bounds("inbox-thread-0-0").is_some());
    assert!(w.debug_bounds("inbox-snoozed").is_none());
    assert!(chat.read_with(w, |chat, _| chat.summary().unread));
    assert_eq!(current(&shell, w), draft);
    w.simulate_input("!");
    assert_eq!(
        draft
            .read_with(w, |chat, cx| chat.draft_text(cx))
            .as_deref(),
        Some("Leave this draft alone!")
    );
}

#[gpui::test]
fn the_inbox_respects_thread_visibility_and_leaves_the_project_filter_alone(
    cx: &mut TestAppContext,
) {
    let (shell, w) = window(cx);
    w.simulate_input("Keep this draft");
    let draft = current(&shell, w);
    let mut away = records(&shell, w, 0, 3);
    away[1].visibility = Visibility::Snoozed { until_ms: None };
    away[2].visibility = Visibility::Archived;
    list(&shell, w, 0, away);
    assert!(w.debug_bounds("clear-project-filter").is_some());
    click(w, "all-projects");
    assert!(w.debug_bounds("clear-project-filter").is_none());
    assert!(w.debug_bounds("inbox-thread-0-0").is_some());
    assert!(w.debug_bounds("inbox-thread-0-1").is_none());
    assert!(w.debug_bounds("inbox-thread-0-2").is_none());
    click(w, "inbox-snooze-0-0");
    assert!(w.debug_bounds("inbox-empty").is_some());
    click(w, "all-projects");
    assert!(w.debug_bounds("clear-project-filter").is_some());
    click(w, "clear-project-filter");
    assert!(w.debug_bounds("thread-title-0-0").is_some());
    assert!(w.debug_bounds("thread-title-0-1").is_none());
    click(w, "snoozed");
    assert!(w.debug_bounds("thread-title-0-1").is_some());
    assert!(w.debug_bounds("thread-title-0-2").is_none());
    click(w, "all-projects");
    assert!(w.debug_bounds("inbox-empty").is_some());
    click(w, "inbox-snoozed");
    assert!(w.debug_bounds("inbox-thread-0-0").is_some());
    assert!(w.debug_bounds("inbox-thread-0-1").is_none());
    click(w, "all-projects");
    assert!(w.debug_bounds("thread-title-0-1").is_some());
    assert_eq!(current(&shell, w), draft);
    w.simulate_input("!");
    assert_eq!(
        draft
            .read_with(w, |chat, cx| chat.draft_text(cx))
            .as_deref(),
        Some("Keep this draft!")
    );
}

#[gpui::test]
fn a_moving_row_cannot_redirect_a_click_or_snooze_a_new_request(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let start = current(&shell, w);
    let saved = records(&shell, w, 0, 2);
    list(&shell, w, 0, saved);
    let other = shell.read_with(w, |s, _| s.spaces[0].threads[1].clone());
    click(w, "all-projects");
    let point = w.debug_bounds("inbox-thread-0-0").unwrap().center();
    w.simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
    feed(&other, w, vec![prompt()]);
    assert_eq!(point, w.debug_bounds("inbox-thread-0-1").unwrap().center());
    w.simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
    assert_eq!(current(&shell, w), start);
    let snooze = w.debug_bounds("inbox-snooze-0-1").unwrap().center();
    w.simulate_mouse_down(snooze, MouseButton::Left, Modifiers::default());
    feed(&other, w, question());
    w.simulate_mouse_up(snooze, MouseButton::Left, Modifiers::default());
    assert!(w.debug_bounds("inbox-snoozed").is_none());
    assert_eq!(current(&shell, w), start);
}

#[gpui::test]
fn the_command_opens_a_virtual_list_that_updates_when_another_space_loads(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.simulate_resize(size(px(720.), px(510.)));
    shell.update(w, |s, cx| {
        s.sidebar_width = px(220.);
        cx.notify();
    });
    w.run_until_parked();
    let header = w.debug_bounds("space-menu").unwrap();
    assert!(header.right() <= w.debug_bounds("all-projects").unwrap().left());
    click(w, "toggle-sidebar");
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("All projects inbox");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("inbox-empty").is_some());
    let saved = records(&shell, w, 0, 120);
    list(&shell, w, 0, saved);
    assert!(w.debug_bounds("inbox-thread-0-0").is_some());
    assert!(w.debug_bounds("inbox-thread-0-119").is_none());
    let mut drawn = 0;
    let lookups = count(Part::DiskLookup, || {
        drawn = count(Part::ThreadRow, || {
            w.update(|window, _| window.refresh());
            w.run_until_parked();
        });
    });
    assert_eq!(lookups, 0);
    assert!(
        (3..20).contains(&drawn),
        "{drawn} rows for a short viewport"
    );
    w.simulate_keystrokes("secondary-{");
    w.run_until_parked();
    let last = w.debug_bounds("inbox-thread-0-119").unwrap();
    let list = w.debug_bounds("inbox").unwrap();
    assert!(list.top() <= last.top() && last.bottom() <= list.bottom());
    assert_eq!(
        current(&shell, w).read_with(w, |chat, _| chat.summary().title),
        "Reply 119"
    );
    w.simulate_keystrokes("secondary-}");
    w.run_until_parked();
    assert!(w.debug_bounds("inbox-thread-0-0").is_some());
    assert_eq!(
        current(&shell, w).read_with(w, |chat, _| chat.summary().title),
        "Reply 0"
    );
}

#[gpui::test]
fn streaming_text_and_hidden_project_loads_leave_the_inbox_alone(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let saved = records(&shell, w, 0, 1);
    list(&shell, w, 0, saved);
    click(w, "all-projects");
    let chat = shell.read_with(w, |s, _| s.spaces[0].threads[0].clone());
    let block: BlockId = serde_json::from_str("1").unwrap();
    let delta = || Event::BlockDelta {
        block,
        text: "Words ".into(),
    };
    let start = Event::BlockStarted {
        block,
        kind: BlockKind::Text,
    };
    feed(&chat, w, vec![prompt(), start, delta()]);
    assert!(w.debug_bounds("inbox-snooze-0-0").is_some());
    let drawn = count(Part::ThreadRow, || feed(&chat, w, vec![delta()]));
    assert_eq!(drawn, 0);
    feed(&chat, w, vec![failed()]);
    assert!(w.debug_bounds("inbox-snooze-0-0").is_none());
    click(w, "toggle-sidebar");
    let later = records(&shell, w, 0, 4);
    assert_eq!(count(Part::Window, || list(&shell, w, 0, later)), 0);
    click(w, "toggle-sidebar");
    assert!(w.debug_bounds("inbox-thread-0-4").is_some());
}

#[gpui::test]
fn restart_keeps_old_snoozed_replies_and_wakes_failures_without_opening_transcripts(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let data = tempfile::tempdir().unwrap();
    let file = data.path().join("spaces.json");
    let history = History::new(data.path().into());
    let (shell, w) = window(cx);
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    let mut saved = records(&shell, w, 0, 3);
    unread(&mut saved[0]);
    unread(&mut saved[1]);
    list(&shell, w, 0, saved.clone());
    click(w, "all-projects");
    click(w, "inbox-snooze-0-1");
    click(w, "inbox-snooze-0-2");
    w.run_until_parked();
    let settings = Settings::load(&file).unwrap();
    assert_eq!(settings.projects[0].snoozed.len(), 2);
    assert!(settings.projects[1].snoozed.is_empty());
    w.update(|window, _| window.remove_window());
    // One thread failed while the window was away. Another has been idle
    // long enough that a normal, already read thread would settle.
    saved[1].session.apply(prompt());
    saved[1].session.apply(failed());
    saved[2].updated_ms = 1;
    for record in &saved {
        history.save(record).unwrap();
    }
    let mut startup = Startup::begin(Some(file.clone()));
    startup.worker.as_mut().unwrap().finish();
    let (root, w) = cx.add_window_view(|window, cx| {
        let shell = cx.new(|cx| Shell::new(startup, window, cx));
        gpui_component::Root::new(shell, window, cx)
    });
    let shell = root.read_with(w, |root, _| {
        root.view().clone().downcast::<Shell>().unwrap()
    });
    w.update(|window, _| window.activate_window());
    w.simulate_resize(size(px(1180.), px(840.)));
    w.run_until_parked();
    assert!(w.debug_bounds("inbox").is_none());
    click(w, "all-projects");
    let failed = w.debug_bounds("inbox-thread-0-1").unwrap();
    assert!(failed.top() < w.debug_bounds("inbox-thread-0-0").unwrap().top());
    assert!(w.debug_bounds("inbox-thread-0-2").is_none());
    click(w, "inbox-snoozed");
    click(w, "inbox-snooze-0-2");
    w.run_until_parked();
    assert!(w.debug_bounds("inbox-snoozed").is_none());
    assert!(w.debug_bounds("inbox-thread-0-2").is_some());
    assert!(
        Settings::load(&file).unwrap().projects[0]
            .snoozed
            .is_empty()
    );
    shell.read_with(w, |shell, cx| {
        assert_eq!(shell.active, 1);
        for thread in &shell.spaces[0].threads {
            let chat = thread.read(cx);
            let handle = shell.engine.thread(chat.id()).unwrap();
            assert!(!handle.read(|thread| thread.record().opened()));
            assert!(chat.draft_text(cx).is_none());
            assert_eq!(chat.summary().unread, chat.id() != saved[2].id);
        }
    });
}
