use super::{add_project, click, finish_slide, pick, setup, swipe};
use globe_core::{
    runtime::Update,
    session::{Command, Event, Outcome},
};
use gpui::{Modifiers, TestAppContext, TouchPhase, VisualTestContext, point, px, size};

fn assert_draft(cx: &mut VisualTestContext, expected: &str) {
    cx.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some(expected)
    );
}

#[gpui::test]
fn split_keeps_both_drafts_and_closes_to_the_original_thread(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.update(|w, _| w.activate_window());
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    cx.simulate_input("first draft");
    click(cx, "new-thread");
    cx.simulate_input("second draft");
    drag(cx, "thread-1", "thread-0");

    let left = cx.debug_bounds("split-left").unwrap();
    let right = cx.debug_bounds("split-right").unwrap();
    assert!(left.right() <= right.left());
    let input_y = cx.debug_bounds("composer").unwrap().top() + px(20.);
    for (i, (pane, draft)) in [(left, "second draft"), (right, "first draft")]
        .into_iter()
        .enumerate()
    {
        cx.simulate_click(point(pane.center().x, input_y), Modifiers::default());
        assert_draft(cx, draft);
        assert_eq!(shell.read_with(cx, |s, _| s.spaces[0].selected), i);
    }

    // What is typed after a click beside the text goes into the message of that pane.
    let beside = point(left.center().x, left.top() + px(120.));
    cx.simulate_click(beside, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("x y");
    cx.run_until_parked();
    assert_draft(cx, "second draftxy");
    cx.simulate_keystrokes("end backspace backspace");

    // In a narrow window one of them has all of the room, and one click leads to the other.
    cx.simulate_click(point(left.center().x, input_y), Modifiers::default());
    cx.simulate_resize(size(px(960.), px(700.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("swap-panes").is_none());
    let card = cx.debug_bounds("card").unwrap();
    // Nobody sees what is answered in the other one.
    let hidden = shell.read_with(cx, |s, _| {
        let space = &s.spaces[0];
        space.threads[1 - space.selected].clone()
    });
    for event in [
        Event::Sent(Command::Prompt("Go".into())),
        Event::TurnFinished {
            outcome: Outcome::Completed,
        },
    ] {
        cx.update(|window, cx| {
            hidden.update(cx, |chat, cx| {
                chat.receive([Update::Event(event)].into_iter(), window, cx)
            });
        });
        cx.run_until_parked();
    }
    assert!(hidden.read_with(cx, |chat, _| chat.summary().unread));
    for (pane, draft) in [
        ("split-left", "second draft"),
        ("split-right", "first draft"),
    ] {
        for other in ["split-left", "split-right"] {
            assert_eq!(cx.debug_bounds(other).is_some(), pane == other);
        }
        let shown = cx.debug_bounds(pane).unwrap();
        assert!(
            shown.left() >= card.left() - px(1.),
            "{pane} {shown:?} {card:?}"
        );
        assert!(
            shown.right() <= card.right() + px(1.),
            "{pane} {shown:?} {card:?}"
        );
        assert_draft(cx, draft);
        click(cx, "next-pane");
        cx.run_until_parked();
    }
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("next-pane").is_none());
    assert!(!hidden.read_with(cx, |chat, _| chat.summary().unread));
    let right = cx.debug_bounds("split-right").unwrap();
    assert!(cx.debug_bounds("split-left").unwrap().right() <= right.left());

    click(cx, "close-split");
    assert!(cx.debug_bounds("split-right").is_none());
    assert_draft(cx, "second draft");
}

#[gpui::test]
fn split_belongs_to_its_space_and_member_clicks_keep_the_group(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    cx.simulate_input("first draft");
    click(cx, "new-thread");
    cx.simulate_input("second draft");
    drag(cx, "thread-1", "thread-0");
    assert!(cx.debug_bounds("split-right").is_some());

    add_project(cx);
    assert!(cx.debug_bounds("split-right").is_none());
    click(cx, "space-0");
    finish_slide(cx);
    assert!(cx.debug_bounds("split-right").is_some());

    click(cx, "thread-1");
    assert!(cx.debug_bounds("split-right").is_some());
    assert_draft(cx, "first draft");
}

#[gpui::test]
fn files_can_share_the_card_with_the_composer(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    let project = tempfile::tempdir().unwrap();
    click(cx, "space-menu");
    click(cx, "open-folder");
    cx.simulate_path_prompt_response(|_| Some(vec![project.path().to_path_buf()]));
    cx.run_until_parked();
    finish_slide(cx);

    cx.simulate_input("draft beside files");
    click(cx, "files");
    assert!(cx.debug_bounds("composer").is_none());
    click(cx, "tool-split");
    let composer = cx.debug_bounds("composer").unwrap();
    let explorer = cx.debug_bounds("explorer").unwrap();
    assert!(composer.right() <= explorer.left());
    assert!(explorer.right() <= cx.debug_bounds("card").unwrap().right());

    // Without room for both, the tool is alone, and nothing is typed behind it.
    cx.simulate_click(composer.center(), Modifiers::default());
    cx.simulate_resize(size(px(1100.), px(760.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("composer").is_none());
    let explorer = cx.debug_bounds("explorer").unwrap();
    assert!(explorer.right() <= cx.debug_bounds("card").unwrap().right());
    cx.simulate_input("unseen");
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("composer").is_some());

    // A name that is being written needs the chat, so the tool goes.
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    let chat = shell.read_with(cx, |s, _| s.spaces[s.active].threads[0].clone());
    cx.update(|window, cx| chat.update(cx, |chat, cx| chat.start_rename(window, cx)));
    cx.run_until_parked();
    cx.simulate_resize(size(px(1100.), px(760.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("explorer").is_none());
    assert!(cx.debug_bounds("composer").is_some());
    cx.simulate_keystrokes("escape");
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    click(cx, "files");
    cx.run_until_parked();

    click(cx, "tool-back");
    assert!(cx.debug_bounds("explorer").is_none());
    assert!(cx.debug_bounds("composer").is_some());
    assert_draft(cx, "draft beside files");
}

#[gpui::test]
fn swapping_changes_which_draft_stays_after_closing(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    cx.simulate_input("first draft");
    click(cx, "new-thread");
    cx.simulate_input("second draft");
    drag(cx, "thread-1", "thread-0");
    click(cx, "swap-panes");
    click(cx, "close-split");
    assert_draft(cx, "first draft");
}

pub(super) fn drag(w: &mut VisualTestContext, from: &'static str, to: &'static str) {
    use gpui::MouseButton::Left;
    let start = w.debug_bounds(from).unwrap().center();
    let end = w.debug_bounds(to).unwrap().center();
    w.simulate_mouse_down(start, Left, Modifiers::default());
    w.simulate_mouse_move(start + point(px(10.), px(1.)), Left, Modifiers::default());
    w.simulate_mouse_move(end, Left, Modifiers::default());
    w.run_until_parked();
    assert!(w.debug_bounds("thread-drag").is_some());
    w.simulate_mouse_up(end, Left, Modifiers::default());
    w.run_until_parked();
}

#[gpui::test]
fn dropping_threads_groups_moves_and_detaches_without_closing_drafts(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1380.), px(850.)));
    w.run_until_parked();
    for draft in ["first", "second"] {
        w.simulate_input(draft);
        click(w, "new-thread");
    }
    w.simulate_input("third");
    drag(w, "thread-2", "thread-1");
    assert!(w.debug_bounds("thread-group-1").is_some());
    assert!(w.debug_bounds("thread-pane-1").is_some());
    assert_draft(w, "first");
    click(w, "thread-0");
    assert!(w.debug_bounds("thread-pane-1").is_none());
    assert!(w.debug_bounds("thread-group-1").is_some());
    click(w, "thread-1");
    assert!(w.debug_bounds("thread-pane-1").is_some());
    assert_draft(w, "second");
    drag(w, "thread-0", "thread-2");
    assert!(w.debug_bounds("thread-pane-2").is_some());
    shell.read_with(w, |s, cx| assert_eq!(s.spaces[0].panes(cx), vec![1, 2, 0]));
    drag(w, "thread-2", "thread-1");
    shell.read_with(w, |s, cx| assert_eq!(s.spaces[0].panes(cx), vec![2, 1, 0]));
    click(w, "detach-thread-0");
    assert!(w.debug_bounds("thread-pane-1").is_none());
    assert_draft(w, "third");
    click(w, "thread-2");
    click(w, "close-split");
    assert!(w.debug_bounds("thread-group").is_none());
    assert_draft(w, "first");
}

#[gpui::test]
fn restoring_a_group_resolves_persisted_ids_and_settling_detaches_one_member(
    cx: &mut TestAppContext,
) {
    use crate::spaces::Settings;
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    let path = project.path().canonicalize().unwrap();
    w.simulate_resize(size(px(1320.), px(840.)));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.use_storage(storage.path().into(), window, cx);
            s.preferences = Some(file.clone());
            s.open_folders(vec![path], window, cx);
        })
    });
    finish_slide(w);
    pick(w, "rename");
    w.simulate_input("Original");
    click(w, "rename-save");
    click(w, "new-thread");
    click(w, "finder-1");
    w.simulate_input("unsent");
    drag(w, "thread-0", "thread-1");
    click(w, "new-thread");
    click(w, "finder-1");
    assert!(w.debug_bounds("thread-pane-1").is_none());
    click(w, "thread-1");
    assert!(w.debug_bounds("thread-pane-1").is_some());
    let saved = Settings::load(&file).unwrap().projects.remove(1);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let space = s.spaces[s.active].id();
            s.remove(space, window, cx);
            s.insert(saved, window, cx);
            s.load_threads(1, window, cx);
            s.switch(1, window, cx);
            s.engine.finish_saving();
        })
    });
    finish_slide(w);
    assert!(w.debug_bounds("thread-group").is_some());
    shell.read_with(w, |s, cx| {
        let space = &s.spaces[1];
        let titles = space
            .panes(cx)
            .into_iter()
            .map(|i| space.threads[i].read(cx).summary().title)
            .collect::<Vec<_>>();
        assert_eq!(titles, ["Original", "unsent"]);
    });
    pick(w, "settle");
    assert!(w.debug_bounds("thread-group").is_none());
    assert!(w.debug_bounds("composer").is_some());
    assert!(w.debug_bounds("settled").is_some());
    assert!(Settings::load(&file).unwrap().projects[1].groups.is_empty());
}

#[gpui::test]
fn cancelled_or_self_drags_do_not_form_groups(cx: &mut TestAppContext) {
    use gpui::MouseButton::Left;
    let (_, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    w.simulate_input("first");
    click(w, "new-thread");
    w.simulate_input("next");
    drag(w, "thread-1", "thread-1");
    assert!(w.debug_bounds("thread-group").is_none());
    let start = w.debug_bounds("thread-0").unwrap().center();
    let end = w.debug_bounds("thread-1").unwrap().center();
    w.simulate_mouse_down(start, Left, Modifiers::default());
    w.simulate_mouse_move(end, Left, Modifiers::default());
    w.simulate_keystrokes("escape");
    w.simulate_mouse_up(end, Left, Modifiers::default());
    assert!(w.debug_bounds("thread-group").is_none());
    assert_draft(w, "next");
}

#[gpui::test]
fn independent_groups_can_move_members_and_reveal_offscreen_panes(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(820.), px(770.)));
    w.run_until_parked();
    for draft in ["fourth", "third", "second"] {
        w.simulate_input(draft);
        click(w, "new-thread");
    }
    w.simulate_input("first");
    drag(w, "thread-1", "thread-0");
    drag(w, "thread-3", "thread-2");
    assert!(w.debug_bounds("thread-group-0").is_some());
    assert!(w.debug_bounds("thread-group-2").is_some());
    click(w, "thread-1");
    assert_draft(w, "second");
    let card = w.debug_bounds("card").unwrap();
    assert!(w.debug_bounds("thread-pane-1").unwrap().right() <= card.right() + px(1.));
    drag(w, "thread-1", "thread-group-2");
    assert!(w.debug_bounds("thread-group-0").is_none());
    shell.read_with(w, |s, cx| assert_eq!(s.spaces[0].panes(cx), vec![2, 3, 1]));
    assert!(w.debug_bounds("thread-pane-2").unwrap().right() <= card.right() + px(1.));
    click(w, "thread-2");
    assert!(w.debug_bounds("thread-pane-0").unwrap().left() >= card.left() - px(1.));
    assert_draft(w, "third");
}

#[gpui::test]
fn swiping_overflowing_panes_scrolls_them_and_keeps_the_space(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    add_project(w);
    click(w, "space-0");
    finish_slide(w);
    for draft in ["first", "second"] {
        w.simulate_input(draft);
        click(w, "new-thread");
    }
    w.simulate_input("third");
    drag(w, "thread-1", "thread-0");
    drag(w, "thread-2", "thread-0");
    click(w, "thread-0");
    w.run_until_parked();
    let left = |w: &mut VisualTestContext| w.debug_bounds("thread-pane-0").unwrap().left();
    let before = left(w);
    swipe(w, -100., 0., TouchPhase::Started);
    w.run_until_parked();
    assert_eq!(shell.read_with(w, |s, _| s.active), 0);
    assert!(left(w) < before);
}

#[gpui::test]
fn settling_the_other_pane_keeps_shortcuts_working(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.update(|w, _| w.activate_window());
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    w.simulate_input("first");
    click(w, "new-thread");
    w.simulate_input("second");
    drag(w, "thread-1", "thread-0");
    let left = w.debug_bounds("split-left").unwrap();
    w.simulate_click(left.center(), Modifiers::default());
    w.run_until_parked();
    assert_eq!(shell.read_with(w, |s, _| s.spaces[0].selected), 0);
    pick(w, "settle");
    w.run_until_parked();
    assert!(w.debug_bounds("split-right").is_none());
    w.simulate_keystrokes(COMMANDS);
    w.run_until_parked();
    assert!(w.debug_bounds("palette").is_some());
}

const COMMANDS: &str = "secondary-k";

#[gpui::test]
fn command_search_keeps_the_keyboard_while_saved_threads_load(cx: &mut TestAppContext) {
    use crate::history::{History, Record};
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let root = shell.read_with(w, |s, _| s.spaces[0].project.root.clone());
    let mut saved = Record::new(root);
    saved.title = "Previous conversation".into();
    History::new(storage.path().into()).save(&saved).unwrap();
    w.simulate_resize(size(px(1200.), px(800.)));
    w.run_until_parked();
    w.simulate_keystrokes(COMMANDS);
    w.simulate_input("New ");
    w.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.use_storage(storage.path().into(), w, cx);
            s.load_threads(0, w, cx);
            s.engine.finish_saving();
        })
    });
    w.run_until_parked();
    shell.read_with(w, |s, cx| {
        assert_eq!(s.spaces[0].threads[0].read(cx).summary().title, saved.title);
    });
    w.simulate_input("thread");
    assert_draft(w, "New thread");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("palette").is_none());
    // The composer that had focus was replaced, so focus belongs to the restored thread.
    w.simulate_input("reply");
    assert_draft(w, "reply");
}
