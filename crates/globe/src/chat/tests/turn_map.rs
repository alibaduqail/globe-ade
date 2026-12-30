use super::{Chat, Record, Worker, click, open, wait_for, worktrees};
use crate::{
    chat::Page,
    graph::{Graph, OpenFile},
    history::Source,
    text_size::TextSize,
};
use globe_core::git::{self, Stop, Target};
use gpui::{
    Entity, Modifiers, MouseButton, MouseUpEvent, PlatformInput, TestAppContext, VisualTestContext,
    px, size,
};
use std::{fs, path::Path};

const DEEP: &str = "src/nested/module/notes.rs";

/// The project is one folder of a larger repository. The two captures include a
/// deletion, a rename from a private path and an edit outside that folder.
fn saved(temp: &Path) -> (Record, Worker, Target) {
    let root = worktrees::project(temp);
    let project = root.join("app");
    fs::create_dir_all(project.join("src/nested/module")).unwrap();
    fs::write(project.join(DEEP), "before_reply\n").unwrap();
    fs::write(project.join("gone.rs"), "deleted_during_reply\n").unwrap();
    fs::write(project.join("private.pem"), "excluded_by_name\n").unwrap();
    fs::write(project.join("other.rs"), "unchanged\n").unwrap();
    worktrees::git(&root, &["add", "app"]);
    worktrees::git(&root, &["commit", "-m", "Project files"]);
    let storage = temp.canonicalize().unwrap().join("support");
    let worker = Worker::start(storage.clone());
    let record = Record::new(project.clone());
    let root = worker.archive.worktree_root(&record);
    let stop = Stop::default();
    let tree = git::create(&project, &root, "map-reply", None, &stop).unwrap();
    let mut record = record.in_worktree(tree.clone());
    let target = Target {
        root,
        project,
        tree,
    };
    let keep =
        |before| git::keep(&target, &storage.join("kept"), &record.id, before, &stop).unwrap();
    let before = keep(true);
    let copy = target.root.join("app");
    fs::remove_file(copy.join("gone.rs")).unwrap();
    fs::rename(copy.join("private.pem"), copy.join("moved.rs")).unwrap();
    fs::write(copy.join(DEEP), "saved_reply\n").unwrap();
    fs::write(target.root.join("outside.rs"), "outside_project\n").unwrap();
    let after = keep(false);
    record
        .session
        .import_exchange("Edit notes".into(), "Done".into());
    record.sources.insert(
        0,
        Source {
            kept: Some(before),
            after: Some(after),
            ..Source::default()
        },
    );
    fs::write(copy.join(DEEP), "later_edit").unwrap();
    (record, worker, target)
}

fn spoken(w: &mut VisualTestContext) -> String {
    w.simulate_accessibility_activation();
    w.update(|_, cx| cx.refresh_windows());
    w.run_until_parked();
    w.update(|window, _| window.debug_a11y_tree_json().unwrap())
}

fn graph(chat: &Entity<Chat>, w: &VisualTestContext) -> Entity<Graph> {
    chat.read_with(w, |chat, _| {
        let Page::TurnMap(map) = &chat.page else {
            panic!("expected the reply map")
        };
        map.graph.clone()
    })
}

fn show(w: &mut VisualTestContext) {
    click(w, "show-turn-map");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-files").is_some(), "{}", spoken(w));
}

#[gpui::test]
fn a_fresh_response_exposes_the_saved_map_without_reopening_the_chat(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = worktrees::project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    assert!(w.debug_bounds("show-turn-map").is_none());
    chat.update(w, |chat, _| {
        chat.thread.use_program(worktrees::agent(temp.path()))
    });
    w.simulate_input("remember_this_reply");
    click(w, "send");
    wait_for(w, "saved files after the recorded reply", |w| {
        chat.read_with(w, |chat, _| {
            chat.thread.read(|thread| thread.changes_for(0).is_ok())
        }) && w.debug_bounds("show-turn-map").is_some()
    });
    assert!(w.debug_bounds("graph").is_none());
    show(w);
    click(w, "turn-map-file-0");
    w.run_until_parked();
    assert!(spoken(w).contains("remember_this_reply"));
}

#[gpui::test]
fn saved_diff_is_separate_from_the_current_file_and_project_map(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let (record, worker, _) = saved(temp.path());
    let (chat, w) = open(cx, record, &worker);
    let ordinary = chat.read_with(w, |chat, _| chat.graph.clone());
    w.simulate_input("unfinished draft");
    show(w);
    let map = graph(&chat, w);
    assert_ne!(map, ordinary);
    assert_eq!(ordinary.read_with(w, |graph, _| graph.small().len()), 0);
    assert!(
        map.read_with(w, |graph, _| graph.small().find(Path::new(DEEP)))
            .is_some()
    );
    let tree = spoken(w);
    assert!(
        tree.contains("2 shown") && tree.contains("1 omitted"),
        "{tree}"
    );
    assert!(tree.contains("Deleted") && tree.contains("gone.rs") && tree.contains(DEEP));
    for hidden in ["private.pem", "moved.rs", "outside.rs", "app/src/"] {
        assert!(!tree.contains(hidden), "{hidden}: {tree}");
    }

    map.update(w, |_, cx| cx.emit(OpenFile(DEEP.into())));
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-diff").is_some());
    for button in ["git-commit", "git-stage", "git-discard", "git-push"] {
        assert!(w.debug_bounds(button).is_none());
    }
    let patch = spoken(w);
    assert!(
        patch.contains("before_reply") && patch.contains("saved_reply"),
        "{patch}"
    );
    assert!(!patch.contains("later_edit"));
    click(w, "turn-map-current");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer-preview").is_some());
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("later_edit")
    );
    click(w, "tool-back");
    w.run_until_parked();
    assert_eq!(
        chat.read_with(w, |chat, cx| chat.typed(cx)),
        "unfinished draft"
    );
}

#[gpui::test]
fn narrow_map_keeps_its_list_and_filters_and_opens_deletions(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let (record, worker, _) = saved(temp.path());
    let (_chat, w) = open(cx, record, &worker);
    show(w);
    for (width, height, scale) in [(1040., 484., 80), (424., 660., 200), (270., 484., 100)] {
        w.update(|_, cx| cx.set_global(TextSize::from(scale)));
        w.simulate_resize(size(px(width), px(height)));
        w.run_until_parked();
        let graph = w.debug_bounds("graph").unwrap();
        let files = w.debug_bounds("turn-map-files").unwrap();
        if width > 900. {
            assert!(graph.right() <= files.left());
        } else {
            assert!(graph.bottom() <= files.top());
        }
        for id in [
            "turn-map-back",
            "turn-map-scope",
            "graph",
            "turn-map-filter",
            "turn-map-file-0",
        ] {
            let bounds = w.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(
                bounds.left() >= px(0.)
                    && bounds.right() <= px(width)
                    && bounds.top() >= px(0.)
                    && bounds.bottom() <= px(height),
                "{width} {id} {bounds:?}"
            );
        }
    }
    click(w, "turn-map-filter");
    w.simulate_input("GONE");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-file-1").is_none());
    assert!(spoken(w).contains("1 of 2 shown"));
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(spoken(w).contains("deleted_during_reply"));
    click(w, "turn-map-current");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-open-error").is_some());
    assert!(w.debug_bounds("explorer").is_none());
    w.simulate_keystrokes("escape escape");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-file-1").is_some());
    w.simulate_keystrokes("down enter");
    w.run_until_parked();
    assert!(spoken(w).contains("saved_reply"));
    click(w, "turn-map-back");
    w.run_until_parked();
    click(w, "turn-map-back");
    w.run_until_parked();
    assert!(w.debug_bounds("composer").is_some());
}

#[gpui::test]
fn a_newer_missing_snapshot_preserves_the_ordinary_review(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let (mut record, worker, _) = saved(temp.path());
    record
        .session
        .import_exchange("Another question".into(), "Done".into());
    record.sources.insert(
        1,
        Source {
            not_kept: Some("Fixture capture unavailable.".into()),
            ..Source::default()
        },
    );
    let (_chat, w) = open(cx, record, &worker);
    click(w, "show-turn-map");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-unavailable").is_some());
    assert!(spoken(w).contains("Fixture capture unavailable."));
    assert!(w.debug_bounds("graph").is_none());
    click(w, "turn-map-back");
    w.run_until_parked();
    click(w, "git-changes");
    wait_for(w, "ordinary review", |w| {
        w.debug_bounds("git-review").is_some()
    });
    assert!(w.debug_bounds("git-back").is_some());
}

#[gpui::test]
fn stale_presses_old_graphs_and_a_replaced_copy_cannot_open_files(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let (record, worker, target) = saved(temp.path());
    let (chat, w) = open(cx, record, &worker);
    show(w);
    let old = graph(&chat, w);
    let at = w.debug_bounds("turn-map-file-0").unwrap().center();
    w.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    w.simulate_keystrokes("/");
    w.simulate_input("notes");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-file-1").is_none());
    w.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert!(w.debug_bounds("turn-map-detail").is_none());
    click(w, "turn-map-back");
    show(w);
    old.update(w, |_, cx| cx.emit(OpenFile(DEEP.into())));
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-files").is_some());
    assert!(w.debug_bounds("turn-map-detail").is_none());
    let current = graph(&chat, w);
    current.update(w, |_, cx| cx.emit(OpenFile("other.rs".into())));
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-neighbor").is_some());
    assert!(w.debug_bounds("explorer").is_none());
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    click(w, "turn-map-file-1");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-diff").is_some());
    fs::rename(&target.root, temp.path().join("old-copy")).unwrap();
    fs::create_dir_all(target.root.join("app/src/nested/module")).unwrap();
    fs::write(target.root.join("app").join(DEEP), "unrelated").unwrap();
    click(w, "turn-map-current");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-open-error").is_some());
    assert!(w.debug_bounds("explorer").is_none());
}

#[gpui::test]
fn leaving_the_copy_cancels_the_in_flight_comparison(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let (record, worker, _) = saved(temp.path());
    let (chat, w) = open(cx, record, &worker);
    let position = w.debug_bounds("show-turn-map").unwrap().center();
    w.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    // Dispatch the release and the engine's folder change in one frame, before
    // the background comparison can return to the chat.
    w.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
        chat.update(cx, |chat, cx| {
            assert!(matches!(chat.page, Page::TurnMap(_)));
            chat.leave_folder(window, cx);
        });
    });
    w.run_until_parked();
    assert!(w.debug_bounds("composer").is_some());
    assert!(w.debug_bounds("graph").is_none());
    assert!(w.debug_bounds("turn-map-files").is_none());
    show(w);
    assert!(w.debug_bounds("graph").is_some());
}

#[gpui::test]
fn current_file_uses_the_verified_subfolder_after_files_used_the_root(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let (record, worker, target) = saved(temp.path());
    let app = target.root.join("app");
    let parked = temp.path().join("parked-app");
    fs::rename(&app, &parked).unwrap();
    let other = target.root.join(DEEP);
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, "UNRELATED_ROOT_FILE").unwrap();
    let (chat, w) = open(cx, record, &worker);
    click(w, "files");
    wait_for(w, "Files falls back to the checkout root", |w| {
        w.debug_bounds("explorer-search").is_some()
    });
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| chat.open_file(DEEP.into(), None, window, cx));
    });
    wait_for(w, "preview under the root", |w| {
        w.debug_bounds("explorer-preview").is_some()
    });
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("UNRELATED_ROOT_FILE")
    );
    click(w, "tool-back");
    w.run_until_parked();
    fs::rename(&parked, &app).unwrap();
    show(w);
    click(w, "turn-map-file-1");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-map-diff").is_some());
    click(w, "turn-map-current");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer-preview").is_some());
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("later_edit")
    );
    click(w, "panel-tab-files");
    wait_for(w, "Files opened in the restored subfolder", |w| {
        w.debug_bounds("explorer-search").is_some() && w.debug_bounds("explorer-row-0").is_some()
    });
    assert_eq!(
        chat.read_with(w, |chat, cx| {
            chat.editable_files().unwrap().read(cx).root().to_owned()
        }),
        app
    );
    assert!(spoken(w).contains("other.rs"));
    click(w, "panel-tab-file-1");
    wait_for(w, "tab in the restored subfolder", |w| {
        w.debug_bounds("explorer-preview").is_some()
    });
    w.write_to_clipboard(gpui::ClipboardItem::new_string("clear".to_owned()));
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("later_edit")
    );
}

#[gpui::test]
fn saved_map_keeps_private_moves_and_link_targets_out_of_the_list(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let (mut record, worker, target) = saved(temp.path());
    let copy = target.root.join("app");
    let private = target.root.join("outside.pem");
    fs::write(&private, "private_marker\n").unwrap();
    for name in ["formerly.rs", "removed.rs"] {
        std::os::unix::fs::symlink("../outside.pem", copy.join(name)).unwrap();
    }
    let stores = temp.path().canonicalize().unwrap().join("support/kept");
    let keep = |before| git::keep(&target, &stores, &record.id, before, &Stop::default()).unwrap();
    let before = keep(true);
    fs::rename(private, copy.join("appears.rs")).unwrap();
    fs::remove_file(copy.join("formerly.rs")).unwrap();
    fs::remove_file(copy.join("removed.rs")).unwrap();
    fs::write(copy.join("formerly.rs"), "ordinary_file\n").unwrap();
    std::os::unix::fs::symlink("../target.pem", copy.join("added.rs")).unwrap();
    fs::write(copy.join("safe.rs"), "visible\n").unwrap();
    let source = record.sources.get_mut(&0).unwrap();
    source.kept = Some(before);
    source.after = Some(keep(false));
    let (_chat, w) = open(cx, record, &worker);
    show(w);
    let tree = spoken(w);
    assert!(tree.contains("safe.rs"), "{tree}");
    for name in [
        "formerly.rs",
        "removed.rs",
        "appears.rs",
        "added.rs",
        "outside.pem",
    ] {
        assert!(!tree.contains(name), "saved list included {name}");
    }
    assert!(tree.contains("4 omitted"), "{tree}");
}
