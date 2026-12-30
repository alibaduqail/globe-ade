//! How someone finds out that a thread needs them, and how they get to it.
use super::{add_project, click, drag, finish_slide, setup, swipe};
use crate::{
    chat::Chat,
    history::{Listing, Record, millis},
    shell::{Settings, Shell},
};
use globe_core::session::{Ask, Command, Event, Outcome};
use gpui::{
    Entity, SystemNotificationResponse, TestAppContext, TouchPhase, VisualTestContext, px, size,
};
use std::time::SystemTime;

const HOUR: u64 = 60 * 60 * 1000;

/// A window on one space with these threads, all used a moment ago.
fn window<'a>(
    cx: &'a mut TestAppContext,
    titles: &[&str],
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.update(|_, cx| cx.set_reduce_motion(true));
    w.run_until_parked();
    list(&shell, w, 0, titles, |_| {});
    (shell, w)
}

/// Lists answered threads in a space, as reading them from disk does.
fn list(
    shell: &Entity<Shell>,
    w: &mut VisualTestContext,
    space: usize,
    titles: &[&str],
    change: fn(&mut Record),
) {
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let root = s.spaces[space].project.root.clone();
            let records = titles.iter().map(|title| {
                let mut record = Record::new(root.clone());
                record.title = (*title).into();
                record.updated_ms = millis(SystemTime::now());
                let session = &mut record.session;
                session.import_exchange("A secret prompt".into(), "A secret reply".into());
                change(&mut record);
                record
            });
            let listing = Listing {
                records: records.collect(),
                ..Default::default()
            };
            s.list_threads(space, Ok(listing), window, cx);
        })
    });
    w.run_until_parked();
}

fn thread(shell: &Entity<Shell>, w: &VisualTestContext, title: &str) -> Entity<Chat> {
    shell.read_with(w, |s, cx| {
        let mut threads = s.spaces.iter().flat_map(|space| &space.threads);
        let found = threads.find(|t| t.read(cx).summary().title == title);
        found.unwrap_or_else(|| panic!("no thread {title}")).clone()
    })
}

/// The title of the thread on screen.
fn open(shell: &Entity<Shell>, w: &VisualTestContext) -> String {
    shell.read_with(w, |s, cx| {
        let space = &s.spaces[s.active];
        let chat = space.threads[space.selected].read(cx);
        chat.summary().title.into_owned()
    })
}

fn feed(chat: &Entity<Chat>, w: &mut VisualTestContext, events: Vec<Event>) {
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    w.run_until_parked();
}

pub(super) fn asks() -> Vec<Event> {
    vec![
        Event::Sent(Command::Prompt("Another secret".into())),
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
                input: serde_json::json!({ "command": "cat secret" }),
                description: Some("Run tests".into()),
                grants: Vec::new(),
                why: Default::default(),
            },
        },
    ]
}

fn withdrawn() -> Event {
    Event::RequestWithdrawn {
        request: serde_json::from_value("r1".into()).unwrap(),
    }
}

/// One reply, from its prompt to its end.
fn reply(chat: &Entity<Chat>, w: &mut VisualTestContext, outcome: Outcome) {
    feed(chat, w, vec![Event::Sent(Command::Prompt("Go".into()))]);
    feed(chat, w, vec![Event::TurnFinished { outcome }]);
}

/// The user is in another app.
fn leave(w: &mut VisualTestContext) {
    w.deactivate_window();
    w.run_until_parked();
}

fn come_back(w: &mut VisualTestContext) {
    w.update(|window, _| window.activate_window());
    w.run_until_parked();
}

#[gpui::test]
fn a_notification_names_the_thread_and_a_click_opens_it(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer", "Prices"]);
    let prices = thread(&shell, w, "Prices");
    add_project(w);
    finish_slide(w);
    // Whoever looks at Globe sees the sidebar.
    feed(&prices, w, asks());
    assert!(w.shown_system_notifications().is_empty());
    feed(&prices, w, vec![withdrawn()]);
    feed(
        &prices,
        w,
        vec![Event::TurnFinished {
            outcome: Outcome::Completed,
        }],
    );

    leave(w);
    feed(&prices, w, asks());
    let shown = w.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    let project = shell.read_with(w, |s, _| s.spaces[0].project.name());
    assert_eq!(shown[0].title, "Prices");
    assert_eq!(shown[0].body, format!("Needs you · {project}"));

    shell.read_with(w, |s, _| assert_eq!((s.active, s.notify.badge), (1, 1)));
    w.simulate_system_notification_response(SystemNotificationResponse {
        tag: shown[0].tag.clone(),
        action_id: None,
    });
    w.run_until_parked();
    assert_eq!(shell.read_with(w, |s, _| s.active), 0);
    assert_eq!(open(&shell, w), "Prices");
}

/// The host showed it while no window was open. On a Mac the click starts Globe,
/// which hears of it before there is a window, and before the threads are listed.
#[gpui::test]
fn a_click_that_starts_globe_opens_the_thread_once_it_is_listed(cx: &mut TestAppContext) {
    for early in [true, false] {
        let mut cx = cx.clone();
        cx.update(|cx| crate::shell::expect_click(None, true, cx));
        let click = |cx: &TestAppContext| {
            cx.simulate_system_notification_response(SystemNotificationResponse {
                tag: "told".into(),
                action_id: None,
            })
        };
        if early {
            click(&cx);
            cx.run_until_parked();
        }
        let (shell, w) = window(&mut cx, &["Footer"]);
        if !early {
            click(w);
            w.run_until_parked();
        }
        assert_eq!(open(&shell, w), "Footer");
        list(&shell, w, 0, &["Prices"], |record| {
            record.id = "told".into()
        });
        assert_eq!(open(&shell, w), "Prices");
        // Once: what is listed later doesn't take the user back.
        let footer = thread(&shell, w, "Footer");
        w.update(|window, cx| shell.update(cx, |s, cx| s.open_thread(&footer, window, cx)));
        list(&shell, w, 0, &["Hours"], |_| {});
        assert_eq!(open(&shell, w), "Footer");
        w.update(|window, _| window.remove_window());
    }
}

#[gpui::test]
fn a_reply_that_ends_in_the_background_stays_unread_until_the_user_is_back(
    cx: &mut TestAppContext,
) {
    let (shell, w) = window(cx, &["Footer"]);
    let footer = thread(&shell, w, "Footer");
    let unread = |w: &VisualTestContext| footer.read_with(w, |chat, _| chat.summary().unread);
    leave(w);
    reply(&footer, w, Outcome::Completed);
    assert!(unread(w), "nobody saw it");
    let shown = w.delivered_system_notifications();
    assert!(shown[0].body.starts_with("Finished · "), "{shown:?}");
    come_back(w);
    assert!(!unread(w));
    assert!(w.delivered_system_notifications().is_empty(), "it was read");

    // The user stopped this one, so it is no news.
    leave(w);
    reply(&footer, w, Outcome::Interrupted);
    assert_eq!(w.shown_system_notifications().len(), 1);
}

#[gpui::test]
fn a_direct_jump_opens_only_the_named_thread_in_another_space(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &[]);
    add_project(w);
    let start = open(&shell, w);
    // The first space restores its selection while the user is elsewhere.
    list(&shell, w, 0, &["Footer", "Prices"], |_| {});
    let footer = thread(&shell, w, "Footer");
    let prices = thread(&shell, w, "Prices");
    for chat in [&footer, &prices] {
        reply(chat, w, Outcome::Completed);
        assert!(chat.read_with(w, |chat, _| chat.summary().unread));
    }

    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Prices");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(open(&shell, w), "Prices");
    assert!(!prices.read_with(w, |chat, _| chat.summary().unread));
    assert!(footer.read_with(w, |chat, _| chat.summary().unread));
    assert!(footer.read_with(w, |chat, cx| chat.draft_text(cx).is_none()));

    w.simulate_keystrokes("secondary-b");
    assert_eq!(open(&shell, w), start);
    w.simulate_keystrokes("secondary-alt-a");
    assert_eq!(open(&shell, w), "Footer");
    assert!(!footer.read_with(w, |chat, _| chat.summary().unread));
}

#[gpui::test]
fn undo_in_another_space_leaves_the_intervening_reply_unread(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer", "Prices"]);
    w.simulate_keystrokes("secondary-shift-s");
    assert_eq!(open(&shell, w), "Prices");
    add_project(w);
    let prices = thread(&shell, w, "Prices");
    reply(&prices, w, Outcome::Completed);
    click(w, "undo");
    assert_eq!(open(&shell, w), "Footer");
    assert!(prices.read_with(w, |chat, _| chat.summary().unread));
}

#[gpui::test]
fn scrolling_a_split_pane_into_view_marks_its_reply_read(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["First", "Second", "Third", "Fourth"]);
    for row in ["thread-1", "thread-2", "thread-3"] {
        drag(w, row, "thread-0");
    }
    click(w, "thread-0");
    click(w, "toggle-sidebar");
    w.simulate_resize(size(px(900.), px(760.)));
    w.run_until_parked();
    let card = w.debug_bounds("card").unwrap();
    let fourth = thread(&shell, w, "Fourth");
    assert!(w.debug_bounds("thread-pane-3").unwrap().left() >= card.right());
    reply(&fourth, w, Outcome::Completed);
    assert!(fourth.read_with(w, |chat, _| chat.summary().unread));

    swipe(w, -900., 0., TouchPhase::Started);
    w.run_until_parked();
    assert!(w.debug_bounds("thread-pane-3").unwrap().right() <= card.right() + px(1.));
    assert_eq!(open(&shell, w), "First", "scrolling kept the selection");
    assert!(!fourth.read_with(w, |chat, _| chat.summary().unread));

    // Even the selected pane can be entirely off screen.
    let first = thread(&shell, w, "First");
    assert!(w.debug_bounds("thread-pane-0").unwrap().right() <= card.left());
    reply(&first, w, Outcome::Completed);
    leave(w);
    reply(&fourth, w, Outcome::Completed);
    assert!(fourth.read_with(w, |chat, _| chat.summary().unread));
    come_back(w);
    assert!(!fourth.read_with(w, |chat, _| chat.summary().unread));
    assert!(first.read_with(w, |chat, _| chat.summary().unread));
}

#[gpui::test]
fn quitting_from_another_app_reports_no_reply_as_cut_off(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer", "Prices"]);
    let prices = thread(&shell, w, "Prices");
    feed(&prices, w, asks());
    leave(w);
    shell.update(w, |s, cx| s.shutdown(cx));
    let ended = Event::ProcessExited { code: None };
    feed(&prices, w, vec![ended]);
    assert!(prices.read_with(w, |chat, _| chat.summary().unread));
    assert!(w.shown_system_notifications().is_empty());
}

#[gpui::test]
fn one_switch_turns_all_of_it_off(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer", "Prices"]);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    w.simulate_keystrokes("secondary-,");
    click(w, "notifications");
    click(w, "notify-switch");
    assert!(!Settings::load(&file).unwrap().notify);
    leave(w);
    feed(&thread(&shell, w, "Prices"), w, asks());
    assert!(w.shown_system_notifications().is_empty());
    assert_eq!(shell.read_with(w, |s, _| s.notify.badge), 0);
    come_back(w);
    click(w, "notify-switch");
    assert!(Settings::load(&file).unwrap().notify);
    assert_eq!(shell.read_with(w, |s, _| s.notify.badge), 1);
    // The switch below it has nothing to do with this one.
    click(w, "awake-switch");
    let saved = Settings::load(&file).unwrap();
    assert!(saved.notify && !saved.stay_awake);
}

#[gpui::test]
fn one_key_goes_through_every_thread_that_needs_the_user(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer", "Prices", "Saturday", "Logo"]);
    add_project(w);
    list(&shell, w, 1, &["Tides", "Maps"], |_| {});
    w.update(|window, cx| shell.update(cx, |s, cx| s.switch(0, window, cx)));
    click(w, "thread-0");
    let next = |w: &mut VisualTestContext| {
        w.simulate_keystrokes("secondary-alt-a");
        w.run_until_parked();
        open(&shell, w)
    };
    let start = open(&shell, w);
    assert_eq!(next(w), start, "nothing waits");

    let finished = thread(&shell, w, "Logo");
    reply(&finished, w, Outcome::Completed);
    for title in ["Prices", "Saturday", "Maps"] {
        feed(&thread(&shell, w, title), w, asks());
    }
    assert_eq!(next(w), "Prices");
    assert_eq!(next(w), "Saturday");
    assert_eq!(next(w), "Maps");
    assert_eq!(shell.read_with(w, |s, _| s.active), 1);
    assert_eq!(next(w), "Prices", "it goes around");

    // An answer moves the row to another part of the list.
    feed(&thread(&shell, w, "Prices"), w, vec![withdrawn()]);
    assert_eq!(next(w), "Saturday");

    // The command bar has it, and finds the threads by what they need.
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("next thread that needs");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(open(&shell, w), "Maps");
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("saturday needs you");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(open(&shell, w), "Saturday");

    // Once nothing waits, the same key goes through the news: what failed, and
    // then what finished.
    for title in ["Saturday", "Maps"] {
        feed(&thread(&shell, w, title), w, vec![withdrawn()]);
    }
    let failed = thread(&shell, w, "Tides");
    let errors = vec!["No".to_owned()];
    reply(&failed, w, Outcome::Failed { errors });
    assert_eq!(next(w), "Tides");
    assert_eq!(next(w), "Logo");
    assert_eq!(next(w), "Logo", "nothing is left");
    // And another goes back to where the user was, and here again.
    w.simulate_keystrokes("secondary-b");
    assert_eq!(open(&shell, w), "Tides");
    w.simulate_keystrokes("secondary-b");
    assert_eq!(open(&shell, w), "Logo");
}

#[gpui::test]
fn a_hidden_sidebar_leaves_a_count_that_goes_to_the_next_one(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer", "Prices"]);
    click(w, "toggle-sidebar");
    assert!(w.debug_bounds("needs-you").is_none());
    feed(&thread(&shell, w, "Prices"), w, asks());
    click(w, "needs-you");
    assert_eq!(open(&shell, w), "Prices");
    click(w, "toggle-sidebar");
    assert!(w.debug_bounds("needs-you").is_none(), "the list shows it");
}

#[gpui::test]
fn a_space_counts_the_threads_that_need_the_user(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer", "Prices", "Saturday"]);
    add_project(w);
    finish_slide(w);
    feed(&thread(&shell, w, "Prices"), w, asks());
    assert!(w.debug_bounds("space-status-0").is_some());
    assert!(w.debug_bounds("needs-you-count").is_none());
    feed(&thread(&shell, w, "Saturday"), w, asks());
    assert!(w.debug_bounds("needs-you-count").is_some());
}

/// The second lines of the first space, in the order of its threads.
fn lines(shell: &Entity<Shell>, w: &VisualTestContext) -> Vec<String> {
    shell.read_with(w, |s, cx| {
        let space = &s.spaces[0];
        let twins = space.twins(cx);
        let now = millis(SystemTime::now());
        let threads = space.threads.iter().enumerate();
        let line = |(i, chat): (usize, &Entity<Chat>)| {
            super::super::status::line(&chat.read(cx).summary(), twins.get(&i), now, cx)
        };
        threads.map(line).collect()
    })
}

#[gpui::test]
fn the_second_line_says_what_a_thread_is_about_now(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer", "Prices", "Saturday", "Logo"]);
    let [prices, saturday, logo] =
        ["Prices", "Saturday", "Logo"].map(|title| thread(&shell, w, title));
    assert_eq!(lines(&shell, w), ["In the last hour"; 4]);
    feed(&prices, w, asks());
    feed(
        &saturday,
        w,
        vec![Event::Sent(Command::Prompt("Go".into()))],
    );
    let errors = vec!["The plan’s limit is used up.\nMore words".into()];
    reply(&logo, w, Outcome::Failed { errors });
    let all = lines(&shell, w);
    assert_eq!(all[1..3], ["Run tests?", "Thinking"]);
    assert!(
        all[3].starts_with("The plan’s limit is used up."),
        "{all:?}"
    );
    assert!(!all[3].contains("More words"));

    // Text that was left in a thread shows there, and the row stays put.
    let row = w.debug_bounds("thread-0").unwrap();
    w.simulate_input("wait, does this");
    click(w, "thread-1");
    assert_eq!(lines(&shell, w)[0], "Unsent text");
    assert_eq!(w.debug_bounds("thread-0").unwrap(), row);
    assert!(w.debug_bounds("thread-status-0").is_some());
}

#[gpui::test]
fn threads_with_one_title_can_be_told_apart(cx: &mut TestAppContext) {
    let (shell, w) = window(cx, &["Footer"]);
    list(&shell, w, 0, &["Same", "Same"], |_| {});
    list(&shell, w, 0, &["Same"], |record| {
        record.model = Some(crate::models::Model {
            provider: crate::accounts::Provider::Codex,
            ..Default::default()
        });
    });
    let all = lines(&shell, w);
    assert_eq!(all[0], "In the last hour");
    assert_eq!(all[1], all[2], "nothing differs");
    assert_ne!(all[1], all[3]);
    assert!(all[3].ends_with(" · In the last hour"), "{all:?}");
}

#[gpui::test]
fn picking_an_old_thread_scrolls_to_its_row_and_unfolds_nothing(cx: &mut TestAppContext) {
    let titles: Vec<_> = (0..60).map(|i| format!("Thread {i}")).collect();
    let titles: Vec<_> = titles.iter().map(String::as_str).collect();
    let (shell, w) = window(cx, &titles);
    list(&shell, w, 0, &["Settled one", "Settled two"], |record| {
        record.updated_ms -= 30 * 24 * HOUR;
    });
    for title in ["Thread 50", "Settled two", "Thread 3"] {
        w.simulate_keystrokes("secondary-k");
        w.simulate_input(title);
        w.simulate_keystrokes("enter");
        w.run_until_parked();
        w.update(|window, cx| window.simulate_next_frame(cx));
        w.run_until_parked();
        assert_eq!(open(&shell, w), title);
        let selected = shell.read_with(w, |s, _| s.spaces[0].selected);
        let row = Box::leak(format!("thread-{selected}").into_boxed_str());
        let row = w.debug_bounds(row).expect("the row is in view");
        assert!(row.top() >= px(44.) && row.bottom() <= px(840.), "{row:?}");
        assert!(shell.read_with(w, |s, _| !s.spaces[0].show_settled));
    }
}
