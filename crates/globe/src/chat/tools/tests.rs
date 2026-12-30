use crate::{
    archive::Worker,
    chat::tests::{click, open, wait_for, worktrees::project},
    history::Record,
};
use globe_engine::thread::WorkspaceChoice;
use gpui::{Modifiers, TestAppContext, px, size};

#[gpui::test]
fn a_panel_tab_keeps_its_draft_when_hidden_closed_or_maximized(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    w.simulate_resize(size(px(1230.), px(760.)));
    w.simulate_input("Leave my prompt alone");
    click(w, "panel-toggle");
    click(w, "panel-add-links");
    w.simulate_input("draft URL");
    w.simulate_keystrokes("secondary-t");
    click(w, "panel-add-files");
    wait_for(w, "file picker", |w| {
        w.debug_bounds("explorer-search").is_some()
    });
    assert!(w.debug_bounds("composer").is_some());
    click(w, "panel-tab-links");
    w.simulate_keystrokes("secondary-alt-shift-e");
    assert!(w.debug_bounds("composer").is_none());
    w.simulate_keystrokes("secondary-w");
    assert!(w.debug_bounds("panel-tab-links").is_none());
    assert!(w.debug_bounds("explorer-search").is_some());
    w.simulate_keystrokes("secondary-shift-t");
    assert!(w.debug_bounds("linked-items").is_some());
    click(w, "tool-back");
    assert!(w.debug_bounds("tool-bar").is_none());
    click(w, "panel-toggle");
    w.simulate_keystrokes("secondary-a secondary-c");
    let copied = w.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("draft URL"));
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), "Leave my prompt alone")
    });
}

#[gpui::test]
fn shift_click_closes_and_reopens_a_range_of_distinct_file_tabs(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.txt"), "First document").unwrap();
    std::fs::write(root.join("b.txt"), "Second document").unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (_chat, w) = open(cx, Record::new(root), &worker);
    w.simulate_keystrokes("secondary-p");
    for row in ["explorer-row-0", "explorer-row-1"] {
        wait_for(w, "file picker", |w| w.debug_bounds(row).is_some());
        click(w, row);
        wait_for(w, "text preview", |w| {
            w.debug_bounds("explorer-preview").is_some()
        });
        if row == "explorer-row-0" {
            w.simulate_keystrokes("secondary-p");
        }
    }
    let first = w.debug_bounds("panel-tab-file-1").unwrap().center();
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    w.simulate_modifiers_change(shift);
    w.simulate_click(first, shift);
    w.simulate_modifiers_change(Modifiers::default());
    w.simulate_keystrokes("secondary-w");
    assert!(w.debug_bounds("panel-tab-file-1").is_none());
    assert!(w.debug_bounds("explorer-search").is_some());
    for text in ["First document", "Second document"] {
        w.simulate_keystrokes("secondary-shift-t");
        wait_for(w, "reopened preview", |w| {
            w.debug_bounds("explorer-preview").is_some()
        });
        w.simulate_keystrokes("secondary-a secondary-c");
        assert_eq!(
            w.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(text)
        );
    }
    assert!(w.debug_bounds("panel-tab-file-2").is_some());
}

#[gpui::test]
fn closing_the_terminal_tab_keeps_the_shell_and_its_input(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    click(w, "terminal");
    wait_for(w, "terminal", |w| w.debug_bounds("terminal-pane").is_some());
    w.simulate_input("state=kept");
    w.simulate_keystrokes("enter");
    w.simulate_input("printf %s $state > saved");
    click(w, "panel-close-terminal");
    assert!(w.debug_bounds("tool-bar").is_none());
    w.simulate_keystrokes("secondary-shift-t enter");
    wait_for(w, "shell input survived closing its tab", |_| {
        std::fs::read_to_string(root.join("saved")).is_ok_and(|s| s == "kept")
    });
    w.simulate_keystrokes(if cfg!(target_os = "macos") {
        "secondary-w"
    } else {
        "ctrl-alt-w"
    });
    if w.debug_bounds("terminal-end-anyway").is_some() {
        click(w, "terminal-end-anyway");
    }
    w.simulate_keystrokes("secondary-shift-t");
    assert!(
        w.debug_bounds("terminal-pane").is_none(),
        "ending the shell is final"
    );
    chat.update(w, |chat, _| chat.shutdown());
}

#[gpui::test]
fn review_comments_survive_switching_and_reopening_the_diff_tab(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = project(tmp.path());
    let worker = Worker::start(tmp.path().join("support"));
    let record = Record::new_in_workspace(root.clone(), WorkspaceChoice::Project);
    let (chat, w) = open(cx, record, &worker);
    w.simulate_resize(size(px(1280.), px(800.)));
    w.simulate_keystrokes("secondary-alt-g");
    wait_for(w, "diff line", |w| w.debug_bounds("git-line-0").is_some());
    let patch = w.debug_bounds("git-diff").unwrap();
    let list = w.debug_bounds("git-file-0").unwrap();
    assert!(
        list.bottom() <= patch.top(),
        "narrow pane stacks files above the patch"
    );
    let line = w.debug_bounds("git-line-0").unwrap().center();
    w.simulate_mouse_move(line, None, Modifiers::default());
    w.run_until_parked();
    click(w, "git-comment-on-0");
    w.simulate_input("Still reviewing");
    click(w, "panel-new");
    w.simulate_keystrokes("l");
    assert!(w.debug_bounds("linked-items").is_some());
    std::fs::write(root.join("extra.txt"), "new while reviewing").unwrap();
    click(w, "panel-tab-diff");
    wait_for(w, "changes made while the tab was hidden", |w| {
        w.debug_bounds("git-file-1").is_some()
    });
    click(w, "panel-close-diff");
    assert!(w.debug_bounds("linked-items").is_some());
    click(w, "panel-reopen");
    wait_for(w, "unsent review", |w| {
        w.debug_bounds("git-comments-add").is_some()
    });
    click(w, "git-comments-add");
    chat.read_with(w, |chat, cx| {
        assert!(chat.typed(cx).contains("Still reviewing"))
    });
}

#[gpui::test]
fn explorer_reference_preserves_draft_and_cursor(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("design spec.md"), "Design notes").unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    w.simulate_input("Explain");
    click(w, "files");
    w.run_until_parked();
    click(w, "explorer-row-0");
    w.run_until_parked();
    click(w, "explorer-attach");
    w.run_until_parked();
    w.simulate_input("please");
    chat.read_with(w, |chat, cx| {
        assert_eq!(
            chat.draft_field().unwrap().read(cx).value().as_ref(),
            r#"Explain @"design spec.md" please"#
        );
        assert!(chat.tools.active.is_none());
        assert!(chat.thread.record().session.turns().is_empty());
    });
}
