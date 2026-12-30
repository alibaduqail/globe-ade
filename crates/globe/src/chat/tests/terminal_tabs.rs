use super::{Record, Worker, click, open, wait, wait_for, worktrees::project};
use crate::terminal::{CloseTerminal, NextTerminal, StackTerminal};
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use rustix::process::{Pid, test_kill_process};
use std::{fs, path::Path};

fn command(w: &mut VisualTestContext, line: &str) {
    w.simulate_input(line);
    w.simulate_keystrokes("enter");
}

fn written(w: &mut VisualTestContext, path: &Path, expected: &str) {
    wait_for(w, expected, |_| {
        fs::read_to_string(path).is_ok_and(|s| s == expected)
    });
}

#[gpui::test]
fn terminal_tabs_preserve_input_background_work_and_draft(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("isolated project");
    fs::create_dir(&root).unwrap();
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.simulate_input("pending prompt");
    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    command(
        w,
        "name=first; echo first-''history; printf %s $$ > pid; printf ready > started",
    );
    written(w, &root.join("started"), "ready");
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    let pid = Pid::from_raw(pid.parse().unwrap()).unwrap();
    command(
        w,
        &format!(
            "{}; printf %s $name > first",
            globe_testing::until("release")
        ),
    );
    click(w, "terminal-new");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("terminal-tab-2").is_some());
    command(
        w,
        "name=second; echo second-''history; printf %s $name > second",
    );
    written(w, &root.join("second"), "second");
    w.simulate_input("printf %s $name > preserved");
    click(w, "tool-back");
    fs::write(root.join("release"), "").unwrap();
    written(w, &root.join("first"), "first");
    assert!(test_kill_process(pid).is_ok());
    chat.read_with(w, |chat, cx| assert_eq!(chat.typed(cx), "pending prompt"));

    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    click(w, "terminal-tab-1");
    command(w, "printf %s $name > selected");
    written(w, &root.join("selected"), "first");
    wait_for(w, "only the original terminal’s history", |w| {
        w.simulate_keystrokes(if cfg!(target_os = "macos") {
            "secondary-a secondary-c"
        } else {
            "ctrl-shift-a ctrl-shift-c"
        });
        w.read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| text.contains("first-history") && !text.contains("second-history"))
    });
    w.simulate_keystrokes("shift-f10");
    w.run_until_parked();
    w.simulate_keystrokes("down enter");
    let draft = chat.read_with(w, |chat, cx| chat.typed(cx));
    assert!(draft.starts_with("pending prompt Terminal 1 line"));
    assert!(draft.contains("first-history"));
    assert!(!draft.contains("second-history"));
    click(w, "terminal");
    w.simulate_keystrokes(if cfg!(target_os = "macos") {
        "secondary-}"
    } else {
        "ctrl-alt-]"
    });
    w.simulate_keystrokes("enter");
    written(w, &root.join("preserved"), "second");
    w.simulate_keystrokes(if cfg!(target_os = "macos") {
        "secondary-{"
    } else {
        "ctrl-alt-["
    });
    w.dispatch_action(CloseTerminal);
    if w.debug_bounds("terminal-end-anyway").is_some() {
        click(w, "terminal-end-anyway");
    }
    wait_for(w, "the first shell is reaped", |_| {
        test_kill_process(pid).is_err()
    });
    assert!(w.debug_bounds("terminal-tab-1").is_none());
    assert!(w.debug_bounds("terminal-tab-2").is_some());
    command(w, "printf %s $name > remains");
    written(w, &root.join("remains"), "second");
    click(w, "terminal-end");
    assert!(w.debug_bounds("terminal-pane").is_none());
    w.simulate_input(" restored");
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), format!("{draft} restored"))
    });
}

#[gpui::test]
fn split_terminal_focus_and_exit_leave_the_other_shell_running(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let worker = Worker::start(temp.path().join("support"));
    let root = temp.path().join("repo");
    fs::create_dir(&root).unwrap();
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    command(w, "name=left; printf %s $name > ready");
    written(w, &root.join("ready"), "left");
    click(w, "terminal-split");
    wait(&chat, w, |chat| !chat.thread.busy());
    let left = w.debug_bounds("terminal-screen-1").unwrap();
    let right = w.debug_bounds("terminal-screen-2").unwrap();
    assert!(left.right() <= right.left());
    command(w, "name=right; printf %s $name > ready");
    written(w, &root.join("ready"), "right");
    click(w, "terminal-screen-1");
    command(w, "printf %s $name > selected");
    written(w, &root.join("selected"), "left");
    for button in ["terminal-end", "terminal-restart"] {
        click(w, "terminal-tab-1");
        let at = w.debug_bounds(button).unwrap().center();
        w.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        w.dispatch_action(NextTerminal);
        w.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        command(w, "printf %s $name > checked");
        written(w, &root.join("checked"), "right");
        fs::remove_file(root.join("checked")).unwrap();
    }
    assert!(w.debug_bounds("terminal-screen-1").is_some());
    assert!(w.debug_bounds("terminal-screen-2").is_some());
    command(w, "exit");
    wait_for(w, "the right shell exits", |w| {
        w.debug_bounds("terminal-tab-2").is_none()
    });
    command(w, "printf %s $name > survivor");
    written(w, &root.join("survivor"), "left");
    w.dispatch_action(StackTerminal);
    wait(&chat, w, |chat| !chat.thread.busy());
    let top = w.debug_bounds("terminal-screen-1").unwrap();
    let bottom = w.debug_bounds("terminal-screen-3").unwrap();
    assert!(top.bottom() <= bottom.top());
    click(w, "terminal-end");
    if w.debug_bounds("terminal-end-anyway").is_some() {
        click(w, "terminal-end-anyway");
    }
    click(w, "terminal-end");
    assert!(w.debug_bounds("terminal-pane").is_none());
}

#[gpui::test]
fn new_terminal_checks_the_threads_copy_and_refuses_a_replacement(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    let copy = chat.read_with(w, |chat, _| chat.working_directory());
    assert_ne!(copy, root);
    click(w, "terminal-new");
    wait(&chat, w, |chat| !chat.thread.busy());
    command(w, "test -t 0 && test -t 1 && printf ready > second");
    written(w, &copy.join("second"), "ready");
    assert!(!root.join("second").exists());

    fs::rename(&copy, temp.path().join("saved")).unwrap();
    fs::create_dir(&copy).unwrap();
    click(w, "terminal-split");
    wait(&chat, w, |chat| !chat.thread.busy());
    chat.read_with(w, |chat, _| assert!(chat.thread.error().is_some()));
    assert!(w.debug_bounds("terminal-pane").is_none());
    click(w, "terminal");
    assert!(w.debug_bounds("terminal-tab-1").is_some());
    assert!(w.debug_bounds("terminal-tab-2").is_some());
    assert!(w.debug_bounds("terminal-tab-3").is_none());
    chat.update(w, |chat, _| chat.shutdown());
}
