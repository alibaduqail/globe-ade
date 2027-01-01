//! The thread list, the list of spaces, and the hidden sidebar.
use super::{click, drag, finish_slide, setup};
use crate::{
    chat::Chat,
    history::{Listing, Record, Visibility, millis},
    shell::{Shell, status, thread_groups::DROP_HINT},
    work::{Part, count},
};
use globe_core::session::{Ask, BlockContent, Command, Event, Outcome};
use gpui::{
    Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, rgb, size,
};
use std::time::{Duration, SystemTime};

/// Opens one empty folder per name, and shows the first space again.
fn add_spaces(
    shell: &Entity<Shell>,
    w: &mut VisualTestContext,
    names: &[&str],
) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let folders = names.iter().map(|name| {
        let folder = dir.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        folder
    });
    let folders = folders.collect();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_folders(folders, window, cx);
            s.switch(0, window, cx);
        })
    });
    finish_slide(w);
    dir
}

fn chat(shell: &Entity<Shell>, w: &VisualTestContext, space: usize, i: usize) -> Entity<Chat> {
    shell.read_with(w, |s, _| s.spaces[space].threads[i].clone())
}

fn feed(chat: &Entity<Chat>, w: &mut VisualTestContext, events: Vec<Event>) {
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    w.run_until_parked();
}

fn prompt() -> Event {
    Event::Sent(Command::Prompt("Go".into()))
}

fn question() -> Event {
    Event::RequestOpened {
        request: serde_json::from_value("r1".into()).unwrap(),
        call: serde_json::from_value("c1".into()).unwrap(),
        ask: Ask::Permission {
            tool: "Bash".into(),
            input: serde_json::json!({}),
            description: None,
            grants: Vec::new(),
            why: Default::default(),
        },
    }
}

fn started() -> Event {
    Event::TurnStarted {
        session: serde_json::from_value("s1".into()).unwrap(),
        model: "model".into(),
        cwd: "/".into(),
    }
}

fn finished() -> Event {
    Event::TurnFinished {
        outcome: Outcome::Completed,
    }
}

fn top(w: &mut VisualTestContext, selector: &'static str) -> gpui::Pixels {
    w.debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"))
        .top()
}

fn move_to(w: &mut VisualTestContext, x: f32, y: f32) {
    w.simulate_mouse_move(point(px(x), px(y)), None, Modifiers::default());
    w.run_until_parked();
}

fn wait(w: &mut VisualTestContext, ms: u64) {
    w.executor().advance_clock(Duration::from_millis(ms));
    w.run_until_parked();
    w.update(|window, cx| window.simulate_next_frame(cx));
    w.run_until_parked();
}

#[gpui::test]
fn the_new_thread_shortcut_makes_room_for_commands_in_a_narrow_sidebar(cx: &mut TestAppContext) {
    let (_, w) = setup(cx);
    w.simulate_resize(size(px(1210.), px(660.)));
    w.run_until_parked();
    super::drag_sidebar(w, 480.);
    w.run_until_parked();
    // Each letter can have a different width. Compare each hint with itself.
    let search_width = w.debug_bounds("commands-shortcut").unwrap().size.width;
    let new_width = w.debug_bounds("new-thread-shortcut").unwrap().size.width;
    assert!(search_width > px(0.) && new_width > px(0.));
    for width in [480., 390., 340., 320., 264., 263., 220., 264.] {
        super::drag_sidebar(w, width);
        w.run_until_parked();
        let sidebar = w.debug_bounds("sidebar").unwrap();
        assert_eq!(sidebar.size.width, px(width));
        let new = w.debug_bounds("new-thread").unwrap();
        let commands = w.debug_bounds("command-bar").unwrap();
        assert!(sidebar.left() <= commands.left() && new.right() <= sidebar.right());
        let filter = w.debug_bounds("space-menu").unwrap();
        let inbox = w.debug_bounds("all-projects").unwrap();
        let folder = w.debug_bounds("open-project").unwrap();
        assert!(commands.right() < filter.left());
        assert!(filter.right() < inbox.left());
        assert!(inbox.right() < folder.left());
        assert!(folder.right() < new.left());
        let search = w.debug_bounds("commands-shortcut");
        let shortcut = w.debug_bounds("new-thread-shortcut");
        if width < 264. {
            assert!(shortcut.is_none());
            assert!(search.is_none());
        } else {
            let shortcut = shortcut.unwrap();
            assert!(new.left() <= shortcut.left() && shortcut.right() <= new.right());
            let search = search.unwrap();
            assert!(commands.left() <= search.left() && search.right() <= commands.right());
            assert_eq!(search.size.width, search_width, "Search at {width}px");
            assert_eq!(shortcut.size.width, new_width, "New thread at {width}px");
        }
    }
}

#[gpui::test]
fn threads_that_need_the_user_come_first_and_a_seen_reply_goes_quiet(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    for draft in ["first", "second", "third"] {
        w.simulate_input(draft);
        click(w, "new-thread");
    }
    // The open thread is 0. It is empty, so it has no row. The others work in
    // the background, except for the draft.
    let [asks, works] = [3, 2].map(|i| chat(&shell, w, 0, i));
    assert!(w.debug_bounds("other-threads").is_none());
    feed(&asks, w, vec![prompt(), started(), question()]);
    // What it holds goes out, so no unsent text is left in it.
    let second = Event::Sent(Command::Prompt("second".into()));
    feed(&works, w, vec![second]);
    let order = [
        "waiting-threads",
        "thread-3",
        "draft-threads",
        "thread-1",
        "running-threads",
        "thread-2",
    ];
    let tops = order.map(|id| top(w, id));
    assert!(tops.is_sorted(), "{tops:?}");
    assert!(w.debug_bounds("thread-0").is_none());

    feed(&works, w, vec![finished()]);
    assert!(w.debug_bounds("running-threads").is_none());
    assert!(top(w, "other-threads") > top(w, "thread-3"));
    assert!(works.read_with(w, |chat, _| chat.summary().unread));
    assert!(w.debug_bounds("thread-status-2").is_some());
    click(w, "thread-2");
    assert!(!works.read_with(w, |chat, _| chat.summary().unread));
    // Opening it dropped the empty thread, so it is now 1.
    assert!(w.debug_bounds("thread-1").is_some());
    assert!(w.debug_bounds("thread-status-1").is_none());
    // A reply that ends on screen was seen.
    feed(&works, w, vec![prompt()]);
    feed(&works, w, vec![finished()]);
    assert!(!works.read_with(w, |chat, _| chat.summary().unread));
}

/// Otherwise the agent that has been idle longest is served last.
#[gpui::test]
fn the_question_that_has_waited_longest_comes_first(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    for draft in ["first", "second", "third"] {
        w.simulate_input(draft);
        click(w, "new-thread");
    }
    // A new thread comes first in the list, and these asked in the other order.
    for i in [2, 3, 1] {
        let chat = chat(&shell, w, 0, i);
        feed(&chat, w, vec![prompt(), started(), question()]);
        std::thread::sleep(Duration::from_millis(2));
    }
    let tops = ["thread-2", "thread-3", "thread-1"].map(|id| top(w, id));
    assert!(tops.is_sorted(), "{tops:?}");
    let first = chat(&shell, w, 0, 2);
    // What an agent does later is no newer question.
    feed(&first, w, vec![started()]);
    let tops = ["thread-2", "thread-3", "thread-1"].map(|id| top(w, id));
    assert!(tops.is_sorted(), "{tops:?}");
    w.simulate_keystrokes("secondary-alt-a");
    w.run_until_parked();
    let open = shell.read_with(w, |s, _| s.spaces[0].threads[s.spaces[0].selected].clone());
    assert_eq!(open, first);
}

/// People line up work and leave.
#[gpui::test]
fn a_row_says_what_waits_behind_a_reply_and_that_it_is_held(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    let chat = chat(&shell, w, 0, 0);
    feed(&chat, w, vec![prompt(), started()]);
    w.simulate_input("And then this");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let line = |w: &VisualTestContext| {
        chat.read_with(w, |chat, cx| status::line(&chat.summary(), None, 0, cx))
    };
    assert!(line(w).starts_with("1 queued · "), "{}", line(w));
    let failed = Outcome::Failed {
        errors: vec!["The network is down".into()],
    };
    feed(&chat, w, vec![Event::TurnFinished { outcome: failed }]);
    assert_eq!(line(w), "1 paused · The network is down");
    // It was seen, and the message still waits for the user.
    assert!(!chat.read_with(w, |chat, _| chat.summary().unread));
    let tally = shell.read_with(w, |shell, cx| shell.space_tally(0, cx));
    assert_eq!(tally.words(), "1 failed");
}

#[gpui::test]
fn the_switcher_keeps_recent_spaces_and_swipes_between_them(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.update(|_, cx| cx.set_reduce_motion(true));
    shell.update(w, |s, cx| {
        s.sidebar_width = px(220.);
        cx.notify();
    });
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let _dir = add_spaces(&shell, w, &names);
    let shown =
        |w: &mut VisualTestContext| shell.read_with(w, |s, cx| s.shown_spaces(px(220.), cx));
    let first = shown(w);
    assert_eq!(first.len(), 5);
    // Space 8 was open before space 0 was.
    assert!(first.contains(&0) && first.contains(&8) && !first.contains(&6));
    let go = |to: usize, w: &mut VisualTestContext| {
        w.update(|window, cx| shell.update(cx, |s, cx| s.switch(to, window, cx)));
        w.run_until_parked();
    };
    for to in [6, 5, 3] {
        go(to, w);
    }
    assert_eq!(shown(w), [0, 3, 5, 6, 8]);
    // Moving between spaces that are shown leaves the row alone.
    let active = |w: &VisualTestContext| shell.read_with(w, |s, _| s.active);
    w.simulate_keystrokes("f6");
    assert_eq!((active(w), shown(w)), (5, vec![0, 3, 5, 6, 8]));
    super::swipe(w, -100., 0., gpui::TouchPhase::Started);
    assert_eq!((active(w), shown(w)), (6, vec![0, 3, 5, 6, 8]));
    for expected in [8, 0] {
        w.simulate_keystrokes("f6");
        assert_eq!(active(w), expected);
    }
    super::swipe(w, 100., 0., gpui::TouchPhase::Started);
    assert_eq!(active(w), 0, "nothing comes before the first space");
}

#[gpui::test]
fn a_swipe_over_a_table_scrolls_it_and_stays_in_the_space(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    let _dir = add_spaces(&shell, w, &["a", "b"]);
    w.update(|_, cx| cx.set_reduce_motion(true));
    let reader = chat(&shell, w, 0, 0);
    let cells = "| a_long_heading_of_a_column ".repeat(12);
    let table = format!("{cells}|\n{}|\n{cells}|", "|---".repeat(12));
    let block = serde_json::from_value(1.into()).unwrap();
    let content = BlockContent::Text(table);
    let aborted = false;
    let reply = Event::BlockCompleted {
        block,
        content,
        aborted,
    };
    feed(&reader, w, vec![prompt(), reply, finished()]);
    let active = |w: &VisualTestContext| shell.read_with(w, |s, _| s.active);
    let swipe = |position, w: &mut VisualTestContext| {
        let delta = super::touchpad(w, -100., 0.);
        w.simulate_event(gpui::ScrollEvent {
            position,
            delta,
            touch_phase: gpui::TouchPhase::Started,
            ..Default::default()
        });
        w.run_until_parked();
        active(w)
    };
    let row = w.debug_bounds("live-answer").unwrap();
    assert_eq!(swipe(row.center(), w), 0);
    // Below it, a swipe is one between spaces.
    let below = point(row.center().x, row.bottom() + px(40.));
    assert_eq!(swipe(below, w), 1);
}

#[gpui::test]
fn a_space_that_was_never_opened_ranks_by_its_newest_thread(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    let _dir = add_spaces(&shell, w, &["a", "b"]);
    let used = millis(SystemTime::now() + Duration::from_secs(3600));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let mut record = Record::new(s.spaces[1].project.root.clone());
            record.title = "Saved".into();
            record.updated_ms = used;
            let listing = Listing {
                records: vec![record],
                ..Default::default()
            };
            s.list_threads(1, Ok(listing), window, cx);
        })
    });
    let used =
        |w: &VisualTestContext, i: usize| shell.read_with(w, |s, _| s.spaces[i].project.used_ms);
    assert!(used(w, 1) > used(w, 0) && used(w, 0) > used(w, 2) - 1);
    // Opening a space makes it the newest, whatever the clock says.
    w.update(|window, cx| shell.update(cx, |s, cx| s.switch(2, window, cx)));
    assert!(used(w, 2) > used(w, 1));
}

#[gpui::test]
fn the_space_picker_builds_only_visible_rows_and_scrolls_with_the_keys(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1100.), px(500.)));
    w.update(|_, cx| cx.set_reduce_motion(true));
    let spaces: Vec<_> = (1..=40).map(|i| format!("space-{i}")).collect();
    let names: Vec<_> = spaces.iter().map(String::as_str).collect();
    let _dir = add_spaces(&shell, w, &names);
    click(w, "space-menu");
    let rows = count(Part::SpaceRow, || {
        w.update(|window, _| window.refresh());
        w.run_until_parked();
    });
    assert!((1..=20).contains(&rows), "{rows} space rows");
    assert!(w.debug_bounds("finder-0").is_some());
    w.simulate_keystrokes("up");
    assert!(w.debug_bounds("finder-0").is_none());
    w.simulate_keystrokes("down");
    assert!(w.debug_bounds("finder-0").is_some());
    w.simulate_keystrokes("up");
    w.simulate_input("space-37");
    assert!(w.debug_bounds("finder-37").is_some());
    w.simulate_keystrokes("enter");
    assert_eq!(shell.read_with(w, |s, _| s.active), 37);
}

#[gpui::test]
fn the_list_of_spaces_finds_one_by_name_and_returns_the_focus(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.update(|_, cx| cx.set_reduce_motion(true));
    let _dir = add_spaces(&shell, w, &["harbor", "bakery", "orchard"]);
    let active = |w: &VisualTestContext| shell.read_with(w, |s, _| s.active);
    w.simulate_input("draft");
    click(w, "space-menu");
    assert!(w.debug_bounds("finder-3").is_some());
    assert!(w.debug_bounds("new-thread").is_none());
    w.simulate_input("bak");
    assert!(w.debug_bounds("finder-3").is_none());
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("finder").is_none());
    w.simulate_input(" kept");
    let draft = |w: &mut VisualTestContext| {
        w.simulate_keystrokes("secondary-a secondary-c");
        w.read_from_clipboard().and_then(|item| item.text())
    };
    assert_eq!(draft(w).as_deref(), Some("draft kept"));

    click(w, "space-menu");
    w.simulate_input("bak");
    w.simulate_keystrokes("enter");
    assert_eq!(active(w), 2);
    // The list opens on the space on screen, and the last one comes next.
    click(w, "space-menu");
    w.simulate_keystrokes("enter");
    assert_eq!(active(w), 2);
    // Clearing a search goes back to it too.
    click(w, "space-menu");
    w.simulate_input("o");
    w.simulate_keystrokes("down backspace enter");
    assert_eq!(active(w), 2);
    click(w, "space-menu");
    w.simulate_keystrokes("down enter");
    assert_eq!(active(w), 0);
    click(w, "space-menu");
    click(w, "finder-3");
    assert_eq!(active(w), 3);
    assert!(w.debug_bounds("finder").is_none());
    // A click on the page closes the list, and so does the name.
    click(w, "space-menu");
    click(w, "composer");
    assert!(w.debug_bounds("finder").is_none());
    click(w, "space-menu");
    click(w, "space-menu");
    assert!(w.debug_bounds("finder").is_none());
}

#[gpui::test]
fn a_hidden_sidebar_peeks_from_the_edge_and_leaves_with_the_pointer(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1000.), px(700.)));
    w.run_until_parked();
    w.simulate_input("draft");
    click(w, "new-thread");
    let draft = chat(&shell, w, 0, 1);
    move_to(w, 600., 300.);
    w.simulate_keystrokes("secondary-alt-s");
    w.run_until_parked();
    let card = w.debug_bounds("card").unwrap();
    assert!(w.debug_bounds("peek").is_none());

    move_to(w, 3., 300.);
    let start = w.debug_bounds("peek").unwrap().left();
    assert!(start < px(0.));
    wait(w, 200);
    assert_eq!(w.debug_bounds("peek").unwrap().left(), px(0.));
    assert_eq!(w.debug_bounds("sidebar").unwrap().size.width, px(264.));
    assert_eq!(w.debug_bounds("card").unwrap(), card, "the page stays put");

    // It works like the sidebar, and a short slip doesn't close it.
    click(w, "thread-1");
    let selected = shell.read_with(w, |s, _| s.spaces[0].selected);
    assert_eq!(chat(&shell, w, 0, selected), draft);
    move_to(w, 500., 300.);
    wait(w, 100);
    move_to(w, 200., 300.);
    wait(w, 600);
    assert_eq!(w.debug_bounds("peek").unwrap().left(), px(0.));

    // The list of spaces keeps it out until the user is done.
    click(w, "space-menu");
    move_to(w, 500., 300.);
    wait(w, 600);
    assert!(w.debug_bounds("finder").is_some());
    w.simulate_keystrokes("escape");
    wait(w, 300);
    wait(w, 300);
    assert!(w.debug_bounds("peek").is_none());
    assert!(shell.read_with(w, |s, _| s.sidebar_collapsed));

    // Showing the sidebar while it peeks keeps it.
    move_to(w, 3., 300.);
    wait(w, 200);
    w.simulate_keystrokes("secondary-alt-s");
    w.run_until_parked();
    assert!(w.debug_bounds("peek").is_none());
    assert_eq!(w.debug_bounds("card").unwrap().left(), px(264.));
}

#[gpui::test]
fn a_right_click_manages_a_thread_without_opening_it(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    w.simulate_input("first");
    click(w, "new-thread");
    w.simulate_input("second");
    let first = chat(&shell, w, 0, 1);
    let choose = |w: &mut VisualTestContext, keys: &str| {
        let row = w.debug_bounds("thread-1").unwrap().center();
        w.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
        w.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
        w.run_until_parked();
        assert!(w.debug_bounds("thread-menu").is_some());
        w.simulate_keystrokes(keys);
        w.run_until_parked();
        assert!(w.debug_bounds("thread-menu").is_none());
    };
    choose(w, "escape");
    choose(w, "down down enter");
    assert!(first.read_with(w, |chat, _| chat.summary().pinned));
    assert!(w.debug_bounds("pinned-threads").is_some());
    assert_eq!(shell.read_with(w, |s, _| s.spaces[0].selected), 0);
    choose(w, "down enter");
    assert!(w.debug_bounds("split-right").is_some());
    choose(w, "down enter");
    assert!(w.debug_bounds("split-right").is_none());
    choose(w, "up enter");
    assert!(first.read_with(w, |chat, _| chat.summary().settled));
}

#[gpui::test]
fn a_row_under_a_dragged_thread_says_what_dropping_does(cx: &mut TestAppContext) {
    let (_, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    w.simulate_input("first");
    click(w, "new-thread");
    w.simulate_input("second");
    assert!(w.debug_bounds("drop-hint-1").is_none());
    let [from, to] = ["thread-0", "thread-1"].map(|id| w.debug_bounds(id).unwrap().center());
    w.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    w.simulate_mouse_move(
        from + point(px(9.), px(0.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    w.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    w.run_until_parked();
    let drawn = |w: &mut VisualTestContext| {
        let hint = w.debug_bounds("drop-hint-1").unwrap();
        w.update(|window, _| {
            window.painted_quads().into_iter().any(|quad| {
                quad.bounds == hint.scale(window.scale_factor())
                    && quad.background.as_solid() == Some(rgb(DROP_HINT).into())
            })
        })
    };
    assert!(drawn(w));
    assert!(w.debug_bounds("drop-hint-0").is_none(), "not on itself");
    let away = point(px(700.), px(400.));
    w.simulate_mouse_move(away, MouseButton::Left, Modifiers::default());
    w.run_until_parked();
    assert!(!drawn(w), "only while it is over the row");
    w.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    w.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    w.run_until_parked();
    assert!(w.debug_bounds("split-right").is_some());
    assert!(w.debug_bounds("drop-hint-1").is_none());
    drag(w, "thread-0", "thread-1");
}

/// Load a saved conversation without creating a view for it.
fn inbox_record(
    shell: &Entity<Shell>,
    w: &mut VisualTestContext,
    space: usize,
    title: &str,
    age_minutes: u64,
    pinned: bool,
    settled: bool,
) -> Entity<Chat> {
    let thread = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let mut record = Record::new(s.spaces[space].project.root.clone());
            record.title = title.into();
            record
                .session
                .import_exchange("Prompt".into(), "Answer".into());
            record.updated_ms = millis(SystemTime::now()) - age_minutes * 60_000;
            record.pinned = pinned;
            record.settled = settled;
            let id = record.id.clone();
            s.list_threads(
                space,
                Ok(Listing {
                    records: vec![record],
                    ..Default::default()
                }),
                window,
                cx,
            );
            s.spaces[space]
                .threads
                .iter()
                .find(|chat| chat.read(cx).id() == id)
                .unwrap()
                .clone()
        })
    });
    w.run_until_parked();
    thread
}

fn current(shell: &Entity<Shell>, w: &VisualTestContext) -> Entity<Chat> {
    shell.read_with(w, |s, _| {
        s.spaces[s.active].threads[s.spaces[s.active].selected].clone()
    })
}

#[gpui::test]
fn snoozed_background_work_stays_quiet_until_it_needs_attention(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1160.), px(860.)));
    let _dir = add_spaces(&shell, w, &["harbor"]);
    w.simulate_input("Current draft");
    let draft = current(&shell, w);
    let background = inbox_record(&shell, w, 1, "Deep work", 10, true, false);
    let visibility =
        |w: &VisualTestContext| background.read_with(w, |chat, _| chat.summary().visibility);
    let choose = |w: &mut VisualTestContext, selector, keys: &str| {
        let row = w.debug_bounds(selector).unwrap().center();
        w.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
        w.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
        w.run_until_parked();
        w.simulate_keystrokes(keys);
        w.run_until_parked();
    };
    feed(&background, w, vec![prompt(), started()]);
    // Split, unpin, then the first snooze preset. No archive while working.
    choose(w, "thread-title-1-0", "down down down enter");
    assert!(visibility(w).snoozed());
    assert_eq!(current(&shell, w), draft);
    assert!(w.debug_bounds("snoozed").is_some());
    assert!(w.debug_bounds("pinned-threads").is_none());
    feed(&background, w, vec![finished()]);
    assert!(visibility(w).snoozed());
    click(w, "snoozed");
    choose(w, "thread-title-1-1", "down enter");
    assert_eq!(visibility(w), Visibility::Visible);
    // Snooze while the agent is running. The next approval brings its row back.
    feed(&background, w, vec![prompt(), started()]);
    choose(w, "thread-title-1-1", "down down down enter");
    assert!(visibility(w).snoozed());
    feed(&background, w, vec![question()]);
    assert_eq!(visibility(w), Visibility::Visible);
    assert!(w.debug_bounds("snoozed").is_none());
    assert!(top(w, "waiting-threads") < top(w, "thread-title-1-1"));
    assert_eq!(current(&shell, w), draft);
    assert!(!background.read_with(w, |chat, _| chat.summary().can_snooze));
    assert!(!background.read_with(w, |chat, _| chat.summary().can_archive));
}

#[gpui::test]
fn archiving_another_projects_thread_and_undo_keep_the_active_draft(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1160.), px(860.)));
    let _dir = add_spaces(&shell, w, &["harbor"]);
    w.simulate_input("Keep me here");
    let draft = current(&shell, w);
    let other = inbox_record(&shell, w, 1, "Coffee", 10, false, false);
    let row = w.debug_bounds("thread-title-1-0").unwrap().center();
    w.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
    w.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
    w.simulate_keystrokes("up up up enter");
    w.run_until_parked();
    assert_eq!(
        other.read_with(w, |chat, _| chat.summary().visibility),
        Visibility::Archived
    );
    assert!(w.debug_bounds("thread-title-1-0").is_none());
    assert!(w.debug_bounds("thread-title-1-1").is_none());
    assert_eq!(current(&shell, w), draft);
    click(w, "undo");
    assert!(other.read_with(w, |chat, _| chat.summary().open()));
    assert_eq!(current(&shell, w), draft);
    w.simulate_input("!");
    assert_eq!(
        draft.read_with(w, |chat, _| chat.summary().title),
        "Keep me here!"
    );
}

#[gpui::test]
fn inbox_mixes_projects_in_activity_order_and_the_keyboard_follows_the_rows(
    cx: &mut TestAppContext,
) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1160.), px(860.)));
    let _dir = add_spaces(&shell, w, &["harbor", "orchard"]);
    let first = inbox_record(&shell, w, 0, "Change a title", 30, false, false);
    let second = inbox_record(&shell, w, 1, "Change a title", 10, false, false);
    let newest = inbox_record(&shell, w, 2, "Fix an empty response", 2, false, false);
    let pin = inbox_record(&shell, w, 1, "Pinned", 120, true, false);
    let settled = inbox_record(&shell, w, 2, "Settled", 45, false, true);
    let order = [
        "pinned-threads",
        "thread-title-1-1",
        "other-threads",
        "thread-title-2-0",
        "thread-title-1-0",
        "thread-title-0-0",
        "settled",
    ];
    let tops = order.map(|id| top(w, id));
    assert!(tops.is_sorted(), "{tops:?}");
    assert!(w.debug_bounds("thread-title-2-1").is_none());
    click(w, "thread-title-1-0");
    assert_eq!(current(&shell, w), second);
    assert!(w.debug_bounds("clear-project-filter").is_none());
    assert_eq!(order.map(|id| top(w, id)), tops);
    for (keys, expected) in [
        ("secondary-}", first),
        ("secondary-}", pin),
        ("secondary-}", newest),
        ("secondary-{", chat(&shell, w, 1, 1)),
    ] {
        w.simulate_keystrokes(keys);
        w.run_until_parked();
        assert_eq!(current(&shell, w), expected);
    }
    click(w, "settled");
    click(w, "thread-title-2-1");
    assert_eq!(current(&shell, w), settled);
    click(w, "settled");
    assert!(
        w.debug_bounds("thread-title-2-1").is_some(),
        "keep the selected settled thread visible"
    );
    click(w, "thread-title-0-0");
    assert!(w.debug_bounds("thread-title-2-1").is_none());
}

#[gpui::test]
fn a_project_filter_scopes_the_list_and_new_threads_until_cleared(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1160.), px(860.)));
    w.update(|_, cx| cx.set_reduce_motion(true));
    let _dir = add_spaces(&shell, w, &["harbor", "orchard"]);
    let harbor = inbox_record(&shell, w, 1, "Harbor task", 10, false, false);
    let orchard = inbox_record(&shell, w, 2, "Orchard task", 3, false, false);
    click(w, "space-menu");
    w.simulate_input("harb");
    w.simulate_keystrokes("enter");
    assert_eq!(current(&shell, w), harbor);
    assert!(w.debug_bounds("thread-title-1-0").is_some());
    assert!(w.debug_bounds("thread-title-2-0").is_none());
    w.simulate_keystrokes("secondary-}");
    assert_eq!(current(&shell, w), harbor);
    click(w, "new-thread");
    assert!(w.debug_bounds("finder").is_none());
    w.simulate_input("Harbor draft");
    click(w, "clear-project-filter");
    assert!(w.debug_bounds("thread-title-2-0").is_some());
    click(w, "new-thread");
    assert!(w.debug_bounds("new-thread-project").is_some());
    assert!(w.debug_bounds("all-projects").is_none());
    w.simulate_input("orch");
    w.simulate_keystrokes("enter");
    assert_ne!(current(&shell, w), orchard);
    assert_eq!(shell.read_with(w, |s, _| s.active), 2);
    w.simulate_input("Orchard draft");
    assert_eq!(
        harbor.read_with(w, |chat, _| chat.summary().title),
        "Harbor task"
    );
    assert_eq!(
        chat(&shell, w, 1, 0).read_with(w, |chat, _| chat.summary().title),
        "Harbor draft"
    );
    assert_eq!(
        current(&shell, w).read_with(w, |chat, _| chat.summary().title),
        "Orchard draft"
    );
    w.simulate_keystrokes("secondary-n");
    assert!(w.debug_bounds("new-thread-project").is_some());
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("new-thread-project").is_none());
    let compose = w.debug_bounds("new-thread").unwrap().center();
    w.simulate_click(
        compose,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    w.run_until_parked();
    assert!(w.debug_bounds("finder").is_none());
    assert!(current(&shell, w).read_with(w, |chat, _| chat.summary().vacant));
    assert_eq!(shell.read_with(w, |s, _| s.active), 2);
    w.simulate_keystrokes("secondary-alt-s secondary-n");
    w.run_until_parked();
    assert!(w.debug_bounds("new-thread-project").is_some());
    w.simulate_input("harb");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(shell.read_with(w, |s, _| s.active), 1);
    assert!(
        w.debug_bounds("sidebar").is_none(),
        "a picker must not unhide the sidebar permanently"
    );
}

#[gpui::test]
fn a_background_request_moves_out_of_working_and_an_unseen_reply_stays_unread(
    cx: &mut TestAppContext,
) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1160.), px(860.)));
    let _dir = add_spaces(&shell, w, &["harbor"]);
    let open = inbox_record(&shell, w, 0, "Here", 30, false, false);
    let background = inbox_record(&shell, w, 1, "Work", 15, false, false);
    let other = inbox_record(&shell, w, 1, "Another thread", 20, false, false);
    feed(&background, w, vec![prompt(), started()]);
    assert!(top(w, "thread-title-0-0") < top(w, "running-threads"));
    assert!(w.debug_bounds("thread-title-1-0").is_none());
    click(w, "running-threads");
    assert!(top(w, "running-threads") < top(w, "thread-title-1-0"));
    click(w, "running-threads");
    assert!(w.debug_bounds("thread-title-1-0").is_none());
    feed(&background, w, vec![question()]);
    assert!(top(w, "waiting-threads") < top(w, "thread-title-1-0"));
    assert!(top(w, "thread-title-1-0") < top(w, "thread-title-0-0"));
    assert_eq!(current(&shell, w), open);
    feed(&background, w, vec![finished()]);
    assert!(background.read_with(w, |chat, _| chat.summary().unread));
    assert!(w.debug_bounds("thread-status-1-0").is_some());
    click(w, "thread-title-1-1");
    assert_eq!(current(&shell, w), other);
    assert!(background.read_with(w, |chat, _| chat.summary().unread));
    click(w, "thread-title-1-0");
    assert_eq!(current(&shell, w), background);
    assert!(!background.read_with(w, |chat, _| chat.summary().unread));
}

#[gpui::test]
fn pressing_a_row_cannot_open_another_project_that_moves_into_its_place(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1160.), px(860.)));
    let _dir = add_spaces(&shell, w, &["harbor", "orchard"]);
    let active = inbox_record(&shell, w, 0, "Local", 30, false, false);
    inbox_record(&shell, w, 1, "Title", 10, false, false);
    let pressed = w.debug_bounds("thread-title-1-0").unwrap().center();
    w.simulate_mouse_down(pressed, MouseButton::Left, Modifiers::default());
    let moved = inbox_record(&shell, w, 2, "Title", 5, false, false);
    assert!(
        w.debug_bounds("thread-title-2-0")
            .unwrap()
            .contains(&pressed)
    );
    w.simulate_mouse_up(pressed, MouseButton::Left, Modifiers::default());
    assert_eq!(current(&shell, w), active);
    click(w, "thread-title-2-0");
    assert_eq!(current(&shell, w), moved);
}

#[gpui::test]
fn background_menu_actions_and_undo_keep_the_active_draft(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1100.), px(780.)));
    let _dir = add_spaces(&shell, w, &["harbor"]);
    w.simulate_input("Draft stays here");
    let draft = current(&shell, w);
    let background = inbox_record(&shell, w, 1, "Work", 10, false, false);
    let menu = |w: &mut VisualTestContext, keys: &str| {
        let row = w.debug_bounds("thread-title-1-0").unwrap().center();
        w.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
        w.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
        w.run_until_parked();
        assert!(w.debug_bounds("thread-menu").is_some());
        w.simulate_keystrokes(keys);
        w.run_until_parked();
        assert!(w.debug_bounds("thread-menu").is_none());
    };
    menu(w, "up enter");
    assert!(background.read_with(w, |chat, _| chat.summary().settled));
    assert_eq!(current(&shell, w), draft);
    click(w, "undo");
    assert!(!background.read_with(w, |chat, _| chat.summary().settled));
    assert_eq!(current(&shell, w), draft);
    menu(w, "up up enter");
    w.simulate_input("Background renamed");
    w.simulate_keystrokes("enter");
    assert_eq!(current(&shell, w), background);
    assert_eq!(
        background.read_with(w, |chat, _| chat.summary().title),
        "Background renamed"
    );
    assert_eq!(
        draft.read_with(w, |chat, _| chat.summary().title),
        "Draft stays here"
    );
}

#[gpui::test]
fn toolbar_opens_a_project_without_filtering_and_rows_fit_the_smallest_sidebar(
    cx: &mut TestAppContext,
) {
    let (shell, w) = setup(cx);
    let folder = tempfile::tempdir().unwrap();
    w.simulate_resize(size(px(720.), px(500.)));
    w.run_until_parked();
    let local = inbox_record(&shell, w, 0, "My first task", 12, false, false);
    click(w, "open-project");
    assert!(w.did_prompt_for_paths());
    w.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files);
        Some(vec![folder.path().into()])
    });
    w.run_until_parked();
    finish_slide(w);
    let here = inbox_record(
        &shell,
        w,
        1,
        "A long title for the narrower of the two windows",
        4,
        false,
        false,
    );
    assert_eq!(current(&shell, w), here);
    for (width, height, sidebar) in [(720., 500., 220.), (1480., 900., 480.)] {
        w.simulate_resize(size(px(width), px(height)));
        w.run_until_parked();
        super::drag_sidebar(w, sidebar);
        let bar = w.debug_bounds("sidebar").unwrap();
        let card = w.debug_bounds("card").unwrap();
        assert_eq!(bar.right(), card.left());
        assert_eq!(card.right(), px(width));
        let header = [
            "command-bar",
            "space-menu",
            "all-projects",
            "open-project",
            "new-thread",
        ];
        let mut right = bar.left();
        for id in header {
            let control = w.debug_bounds(id).unwrap();
            assert!(
                right <= control.left() && control.right() <= bar.right(),
                "{id}: {control:?}"
            );
            right = control.right();
        }
        let row = w.debug_bounds("thread-0").unwrap();
        let name = w.debug_bounds("thread-project-1-0").unwrap();
        let title = w.debug_bounds("thread-title-1-0").unwrap();
        let detail = w.debug_bounds("thread-line-0").unwrap();
        let provider = w.debug_bounds("thread-provider-1-0").unwrap();
        let age = w.debug_bounds("thread-age-1-0").unwrap();
        assert!(name.bottom() <= title.top() && title.bottom() <= detail.top());
        assert!(name.right() <= age.left() && detail.right() <= provider.left());
        assert!(row.top() <= name.top() && detail.bottom() <= row.bottom());
        assert!(bar.left() < row.left() && row.right() < bar.right());
        assert!(row.left() <= title.left() && title.right() <= row.right());
        assert!(age.right() <= row.right() && provider.right() <= row.right());
        assert!(w.debug_bounds("thread-title-0-0").is_some());
    }
    click(w, "command-bar");
    w.simulate_input("My first task");
    w.simulate_keystrokes("enter");
    assert_eq!(current(&shell, w), local);
}

#[gpui::test]
fn a_reused_saved_id_cannot_open_the_other_projects_conversation(cx: &mut TestAppContext) {
    use crate::history::History;
    let (shell, w) = setup(cx);
    let _dir = add_spaces(&shell, w, &["one", "two", "three", "four"]);
    let storage = tempfile::tempdir().unwrap();
    let history = History::new(storage.path().into());
    for [first, second] in [[1, 2], [4, 3]] {
        let root = |i: usize| shell.read_with(w, |s, _| s.spaces[i].project.root.clone());
        let mut original = Record::new(root(first));
        original.title = "Only in the first project".into();
        let mut duplicate = Record::new(root(second));
        duplicate.id = original.id.clone();
        duplicate.title = "Other project, reused id".into();
        let mut independent = Record::new(root(second));
        independent.title = "Unaffected conversation".into();
        for record in [&original, &duplicate, &independent] {
            history.save(record).unwrap();
        }
        for (index, path) in [(first, &original.project), (second, &duplicate.project)] {
            let listing = history.list(path).unwrap();
            assert_eq!(listing.unreadable, 0);
            w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    s.list_threads(index, Ok(listing), window, cx);
                })
            });
        }
        w.update(|window, cx| shell.update(cx, |s, cx| s.switch(second, window, cx)));
        w.run_until_parked();
        shell.read_with(w, |s, cx| {
            let labels = |i: usize| {
                s.spaces[i]
                    .threads
                    .iter()
                    .map(|thread| thread.read(cx).summary().title.into_owned())
                    .collect::<Vec<_>>()
            };
            assert_eq!(labels(first), ["Only in the first project"]);
            assert_eq!(labels(second), ["Unaffected conversation"]);
        });
        assert!(w.debug_bounds("unread-threads").is_some());
        assert_eq!(history.list(&duplicate.project).unwrap().records.len(), 2);
    }
}
