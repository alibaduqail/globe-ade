use super::{add_project, click, finish_slide, setup};
use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px, size};

fn assert_draft(cx: &mut VisualTestContext, expected: &str) {
    cx.simulate_keystrokes("cmd-a cmd-c");
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some(expected)
    );
}

#[gpui::test]
fn split_keeps_both_drafts_and_closes_to_the_original_thread(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    cx.simulate_input("first draft");
    click(cx, "new-thread");
    cx.simulate_input("second draft");
    click(cx, "split-thread-1");

    let left = cx.debug_bounds("split-left").unwrap();
    let right = cx.debug_bounds("split-right").unwrap();
    assert!(left.right() <= right.left());
    let input_y = cx.debug_bounds("composer").unwrap().top() + px(20.);
    for (pane, draft) in [(left, "second draft"), (right, "first draft")] {
        cx.simulate_click(point(pane.center().x, input_y), Modifiers::default());
        assert_draft(cx, draft);
    }

    click(cx, "close-split");
    assert!(cx.debug_bounds("split-right").is_none());
    assert_draft(cx, "second draft");
}

#[gpui::test]
fn split_belongs_to_its_space_until_a_thread_is_selected(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    cx.simulate_input("first draft");
    click(cx, "new-thread");
    cx.simulate_input("second draft");
    click(cx, "split-thread-1");
    assert!(cx.debug_bounds("split-right").is_some());

    add_project(cx);
    assert!(cx.debug_bounds("split-right").is_none());
    click(cx, "space-0");
    finish_slide(cx);
    assert!(cx.debug_bounds("split-right").is_some());

    click(cx, "thread-1");
    assert!(cx.debug_bounds("split-right").is_none());
    assert_draft(cx, "first draft");
}

#[gpui::test]
fn files_can_share_the_card_with_the_composer(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    let project = tempfile::tempdir().unwrap();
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
    click(cx, "split-thread-1");
    click(cx, "swap-panes");
    click(cx, "close-split");
    assert_draft(cx, "first draft");
}
