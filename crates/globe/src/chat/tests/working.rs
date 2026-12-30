use super::{
    Chat, Record, Worker, click, open, wait, wait_for,
    worktrees::{git, project},
};
use crate::document::Edit;
use globe_core::git::Workspace;
use globe_engine::thread::WorkspaceChoice;
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};
use std::{cell::RefCell, fs, os::unix::fs::symlink, path::Path, rc::Rc};

fn edit_request(chat: &Entity<Chat>, w: &mut VisualTestContext) -> Edit {
    wait_for(w, "editable file", |w| {
        w.debug_bounds("explorer-edit-here").is_some()
    });
    let request = Rc::new(RefCell::new(None));
    let heard = request.clone();
    w.update(|_, cx| {
        cx.subscribe(chat, move |_, edit: &Edit, _| {
            *heard.borrow_mut() = Some(edit.clone());
        })
        .detach();
    });
    click(w, "explorer-edit-here");
    w.run_until_parked();
    request
        .take()
        .expect("Files offered the editor the current file")
}

#[gpui::test]
fn the_diff_opens_only_the_selected_project_file_and_preserves_unsent_words(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let folder = project(temp.path()).join("src");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("a"), "first\n").unwrap();
    fs::write(folder.join("b"), "second\n").unwrap();
    let worker = Worker::start(temp.path().join("support"));
    let record = Record::new_in_workspace(folder.clone(), WorkspaceChoice::Project);
    let (chat, w) = open(cx, record, &worker);
    w.simulate_resize(size(px(1120.), px(800.)));
    w.simulate_input("Keep my draft");
    click(w, "git-changes");
    wait_for(w, "all three changes", |w| {
        w.debug_bounds("git-file-2").is_some()
    });
    assert!(
        w.debug_bounds("git-open-file").is_none(),
        "module is outside src"
    );

    w.simulate_keystrokes("down");
    w.run_until_parked();
    let pressed = w.debug_bounds("git-open-file").unwrap().center();
    w.simulate_mouse_down(pressed, MouseButton::Left, Modifiers::default());
    w.simulate_keystrokes("down");
    w.run_until_parked();
    w.simulate_mouse_up(pressed, MouseButton::Left, Modifiers::default());
    w.run_until_parked();
    assert!(w.debug_bounds("git-review").is_some());
    assert!(w.debug_bounds("explorer-preview").is_none());

    let line = w.debug_bounds("git-line-0").unwrap().center();
    w.simulate_mouse_move(line, None, Modifiers::default());
    w.run_until_parked();
    click(w, "git-comment-on-0");
    w.simulate_input("Check this");
    w.simulate_keystrokes("o");
    w.run_until_parked();
    assert!(w.debug_bounds("git-comment-field").is_some());
    click(w, "git-open-file");
    let edit = edit_request(&chat, w);
    assert_eq!(edit.root, folder);
    assert_eq!(edit.path, Path::new("b"));
    assert_eq!(edit.preview, "second\n");
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.draft_value(cx), "Keep my draft");
        assert_eq!(chat.comments.count, 1);
        assert!(chat.comments.text.contains("Check this"));
    });
    click(w, "tool-back");
    click(w, "git-changes");
    wait_for(w, "unsent comment", |w| {
        w.debug_bounds("git-comments-add").is_some()
    });
    click(w, "git-comments-add");
    chat.read_with(w, |chat, cx| {
        let draft = chat.draft_value(cx);
        assert!(draft.starts_with("Keep my draft\n\nsrc/b:1"));
        assert!(draft.contains("Check this"));
    });
}

#[gpui::test]
fn the_file_key_opens_the_worktree_rename_as_it_is_now(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    click(w, "git-setup");
    w.run_until_parked();
    click(w, "git-create");
    wait(&chat, w, |chat| !chat.thread.busy());
    let folder = chat.read_with(w, |chat, _| chat.working_directory());
    git(&folder, &["mv", "module", "new name"]);
    click(w, "git-changes");
    wait_for(w, "rename", |w| w.debug_bounds("git-unstage").is_some());
    fs::write(folder.join("new name"), "after staging").unwrap();
    w.simulate_keystrokes("o");
    let edit = edit_request(&chat, w);
    assert_eq!(edit.root, folder.canonicalize().unwrap());
    assert_eq!(edit.path, Path::new("new name"));
    assert_eq!(edit.preview, "after staging");
    assert_eq!(git(&folder, &["show", ":new name"]), "base");
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
}

#[gpui::test]
fn a_mismatch_link_or_deletion_cannot_redirect_a_review_click(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let other = tempfile::tempdir().unwrap();
    let foreign = project(other.path());
    let worker = Worker::start(temp.path().join("support"));
    let record = Record::new_in_workspace(root.clone(), WorkspaceChoice::Project);
    let (chat, w) = open(cx, record, &worker);
    click(w, "git-changes");
    wait_for(w, "open action", |w| {
        w.debug_bounds("git-open-file").is_some()
    });
    let review = chat.read_with(w, |chat, _| chat.tools.review.clone().unwrap());
    let reopen = |w: &mut VisualTestContext, folder| {
        w.update(|window, cx| {
            review.update(cx, |r, cx| {
                r.reopen(Workspace::Project(folder), None, window, cx)
            })
        });
        w.run_until_parked();
    };
    reopen(w, foreign.clone());
    click(w, "git-open-file");
    w.run_until_parked();
    assert!(w.debug_bounds("git-review").is_some());
    reopen(w, root.clone());
    let path = root.join("module");
    fs::remove_file(&path).unwrap();
    symlink(foreign.join("module"), &path).unwrap();
    click(w, "git-open-file");
    w.run_until_parked();
    assert!(w.debug_bounds("git-error").is_some());
    assert!(w.debug_bounds("explorer-preview").is_none());
    click(w, "git-refresh");
    w.run_until_parked();
    assert!(w.debug_bounds("git-open-file").is_none());
    fs::remove_file(path).unwrap();
    click(w, "git-refresh");
    w.run_until_parked();
    assert!(w.debug_bounds("git-discard").is_some());
    assert!(w.debug_bounds("git-open-file").is_none());
}
