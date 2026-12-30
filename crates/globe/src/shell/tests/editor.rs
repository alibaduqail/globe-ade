//! Drive the local file editor through the same Files pane as the user.
use super::{Shell, click, first_run::open, safety::selected};
use gpui::{
    ClipboardItem, Entity, OperatingSystem, PlatformInfo, PlatformTarget, TestAppContext,
    VisualTestContext, px, size,
};
use std::{fs, os::unix::fs::symlink, path::Path, time::Duration};

fn edit<'a>(
    cx: &'a mut TestAppContext,
    data: &Path,
    contents: &str,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let root = data.join("Atlas");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("notes.md"), contents).unwrap();
    let (shell, w) = open(cx, data, "Atlas");
    w.simulate_input("Keep the thread draft");
    click(w, "files");
    w.run_until_parked();
    click(w, "explorer-row-0");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer-preview").is_some());
    click(w, "explorer-edit-here");
    w.run_until_parked();
    assert!(w.debug_bounds("workspace-editor").is_some());
    assert!(w.debug_bounds("file-error").is_none());
    assert!(w.debug_bounds("file-save").is_some());
    (shell, w)
}

fn replace(w: &mut VisualTestContext, value: &str) {
    w.simulate_keystrokes("secondary-a");
    w.simulate_input(value);
    w.run_until_parked();
    assert!(
        w.debug_bounds("file-dirty").is_some(),
        "editing should mark the file as unsaved"
    );
}

fn clipboard(w: &mut VisualTestContext) -> String {
    w.read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default()
}

fn draft(shell: &Entity<Shell>, w: &VisualTestContext) -> String {
    selected(shell, w).read_with(w, |chat, cx| chat.typed(cx))
}

#[gpui::test]
fn file_save_keeps_the_composer_draft_and_refreshes_the_original_preview(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let (shell, w) = edit(cx, profile.path(), "Before\n");
    let path = profile.path().join("Atlas/notes.md");
    w.simulate_resize(size(px(640.), px(480.)));
    w.run_until_parked();
    let page = w.debug_bounds("workspace-editor").unwrap();
    let save = w.debug_bounds("file-save").unwrap();
    let close = w.debug_bounds("file-done").unwrap();
    assert!(page.contains(&save.center()) && page.contains(&close.center()));
    replace(w, "A file change that I reviewed.");
    assert_eq!(fs::read_to_string(&path).unwrap(), "Before\n");
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "A file change that I reviewed."
    );
    assert!(w.debug_bounds("file-dirty").is_none());
    assert_eq!(draft(&shell, w), "Keep the thread draft");
    click(w, "file-done");
    w.run_until_parked();
    assert!(w.debug_bounds("workspace-editor").is_none());
    assert!(w.debug_bounds("explorer-preview").is_some());
    w.write_to_clipboard(ClipboardItem::new_string(String::new()));
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(clipboard(w), "A file change that I reviewed.");
    w.simulate_keystrokes("escape escape");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer").is_none());
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert_eq!(
        draft(&shell, w),
        "",
        "stash must work again in the composer"
    );
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert_eq!(draft(&shell, w), "Keep the thread draft");
}

#[gpui::test]
fn an_agent_write_requires_review_and_a_second_save_checks_again(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("Atlas/notes.md");
    let (shell, w) = edit(cx, profile.path(), "Morning");
    replace(w, "My version");
    // Use same-length text so neither mtime nor file size alone can prove identity.
    fs::write(&path, "Evening").unwrap();
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert!(w.debug_bounds("file-conflict").is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), "Evening");
    click(w, "file-copy");
    assert_eq!(clipboard(w), "My version");
    click(w, "file-keep-mine");
    w.run_until_parked();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "Evening",
        "review is not a write"
    );
    let later = profile.path().join("new-file");
    fs::write(&later, "A later replacement").unwrap();
    fs::rename(&later, &path).unwrap();
    click(w, "file-save");
    w.run_until_parked();
    assert!(w.debug_bounds("file-conflict").is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), "A later replacement");
    click(w, "file-keep-mine");
    w.run_until_parked();
    click(w, "file-save");
    w.run_until_parked();
    assert_eq!(fs::read_to_string(&path).unwrap(), "My version");
    assert_eq!(draft(&shell, w), "Keep the thread draft");
}

#[gpui::test]
fn closing_or_quitting_a_dirty_editor_needs_explicit_discard(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let (shell, w) = edit(cx, profile.path(), "Existing file");
    replace(w, "Unsaved work");
    assert!(!w.simulate_close());
    w.run_until_parked();
    assert!(w.debug_bounds("file-discard").is_some());
    click(w, "file-keep-editing");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-n secondary-shift-h secondary-q");
    w.run_until_parked();
    assert!(w.debug_bounds("file-discard").is_some());
    assert!(w.debug_bounds("connect-direct").is_none());
    click(w, "file-keep-editing");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(clipboard(w), "Unsaved work");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    w.executor().advance_clock(Duration::from_secs(1));
    click(w, "file-discard");
    w.run_until_parked();
    assert!(w.debug_bounds("workspace-editor").is_none());
    assert_eq!(
        fs::read_to_string(profile.path().join("Atlas/notes.md")).unwrap(),
        "Existing file"
    );
    assert_eq!(draft(&shell, w), "Keep the thread draft");
}

#[gpui::test]
fn a_redirected_file_stays_untouched_and_the_draft_is_copyable_on_linux_keys(
    cx: &mut TestAppContext,
) {
    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Linux,
        target: PlatformTarget::Native,
    });
    let profile = tempfile::tempdir().unwrap();
    let (_, w) = edit(cx, profile.path(), "In the project");
    let path = profile.path().join("Atlas/notes.md");
    let target = profile.path().join("outside");
    fs::write(&target, "Outside").unwrap();
    // The platform override changes Globe's shortcuts. The input widget
    // compiles Select All for the actual OS running the test.
    w.update(|window, cx| window.dispatch_action(Box::new(gpui_base::input::SelectAll), cx));
    w.run_until_parked();
    w.simulate_input("Keep this version");
    fs::remove_file(&path).unwrap();
    symlink(&target, &path).unwrap();
    w.simulate_keystrokes("ctrl-s");
    w.run_until_parked();
    assert!(w.debug_bounds("file-error").is_some());
    assert_eq!(fs::read_to_string(&target).unwrap(), "Outside");
    assert!(path.is_symlink());
    click(w, "file-copy");
    assert_eq!(clipboard(w), "Keep this version");
    assert!(!w.simulate_close());
}

#[gpui::test]
fn the_edit_command_changes_only_the_prepared_worktree(cx: &mut TestAppContext) {
    use super::safety::wait_for;
    let data = tempfile::tempdir().unwrap();
    let (shell, w, root) = super::launches::open(cx, data.path());
    w.simulate_input("Hold this prompt while I edit");
    click(w, "files");
    wait_for(w, "explorer-row-0");
    let working = selected(&shell, w).read_with(w, |chat, _| chat.working_directory());
    assert_ne!(root, working);
    assert_eq!(fs::read_to_string(working.join("module")).unwrap(), "base");
    click(w, "explorer-row-0");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer-preview").is_some());
    assert!(w.debug_bounds("explorer-edit-here").is_some());
    selected(&shell, w).read_with(w, |chat, cx| {
        let _ = chat.edit_workspace().expect("active worktree");
        assert!(
            chat.editable_files()
                .unwrap()
                .read(cx)
                .edit_target()
                .is_some()
        );
    });
    w.simulate_keystrokes("secondary-k");
    w.run_until_parked();
    assert!(w.debug_bounds("palette").is_some());
    w.simulate_input("Edit here");
    w.run_until_parked();
    assert!(w.debug_bounds("palette-empty").is_none());
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("palette").is_none());
    assert!(w.debug_bounds("workspace-editor").is_some());
    replace(w, "Only on this branch");
    click(w, "file-save");
    w.run_until_parked();
    assert_eq!(
        fs::read_to_string(working.join("module")).unwrap(),
        "Only on this branch"
    );
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
    assert_eq!(draft(&shell, w), "Hold this prompt while I edit");
    assert!(!working.join("called").exists());
    assert!(!root.join("called").exists());
}

#[gpui::test]
fn a_local_git_edit_is_bound_to_the_branch_that_was_opened(cx: &mut TestAppContext) {
    use crate::chat::tests::worktrees::git;
    let data = tempfile::tempdir().unwrap();
    let (_, w, root) = super::launches::open(cx, data.path());
    click(w, "workspace-local");
    w.run_until_parked();
    click(w, "files");
    w.run_until_parked();
    click(w, "explorer-row-0");
    w.run_until_parked();
    click(w, "explorer-edit-here");
    w.run_until_parked();
    replace(w, "Reviewed locally");
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    let path = root.join("module");
    assert_eq!(fs::read_to_string(&path).unwrap(), "Reviewed locally");
    replace(w, "Unsaved local edit");
    git(&root, &["switch", "alternative"]);
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert!(w.debug_bounds("file-error").is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), "Reviewed locally");
    click(w, "file-copy");
    assert_eq!(clipboard(w), "Unsaved local edit");
    assert!(!root.join("called").exists());
}

#[gpui::test]
fn a_detached_file_editor_protects_unsaved_text_in_both_windows(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("Atlas");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("notes.md"), "Existing file").unwrap();
    let (shell, main) = open(cx, profile.path(), "Atlas");
    main.simulate_input("Leave my draft");
    shell.update(main, |shell, _| shell.popouts.enabled = true);
    main.dispatch_action(crate::shell::PopOutThread);
    main.run_until_parked();
    let here = main.update(|window, _| window.window_handle());
    let other = main.cx.windows().into_iter().find(|w| *w != here).unwrap();
    let mut popout = VisualTestContext::from_window(other, &main.cx);
    click(&mut popout, "files");
    popout.run_until_parked();
    click(&mut popout, "explorer-row-0");
    popout.run_until_parked();
    click(&mut popout, "explorer-edit-here");
    popout.run_until_parked();
    assert!(popout.debug_bounds("workspace-editor").is_some());
    assert!(main.debug_bounds("workspace-editor").is_none());
    replace(&mut popout, "Unpublished");
    assert!(!main.simulate_close());
    popout.run_until_parked();
    assert!(popout.debug_bounds("file-discard").is_some());
    click(&mut popout, "file-keep-editing");
    popout.run_until_parked();
    assert!(!popout.simulate_close());
    popout.run_until_parked();
    popout.executor().advance_clock(Duration::from_secs(1));
    click(&mut popout, "file-discard");
    popout.run_until_parked();
    click(main, "bring-thread-back");
    main.run_until_parked();
    assert_eq!(main.cx.windows().len(), 1);
    assert_eq!(draft(&shell, main), "Leave my draft");
    assert_eq!(
        fs::read_to_string(root.join("notes.md")).unwrap(),
        "Existing file"
    );
}
