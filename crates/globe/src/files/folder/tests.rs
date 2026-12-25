use super::{Changes, Folder, LINGER, Watch};
use crate::files::Listing;
use gpui::{Entity, TestAppContext};
use std::{fs, path::Path, thread, time::Duration};

fn settle(cx: &mut TestAppContext, time: Duration) {
    cx.run_until_parked();
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

fn looks(folder: &Entity<Folder>, cx: &TestAppContext) -> usize {
    folder.read_with(cx, |folder, _| folder.looks)
}

#[gpui::test]
fn a_folder_is_looked_at_only_when_someone_needs_it(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("a"), "").unwrap();
    let folder = cx.update(|cx| Folder::at(root, cx));
    let need = |cx: &mut TestAppContext| folder.update(cx, |folder, cx| folder.need(cx));
    settle(cx, Duration::from_secs(1));
    assert_eq!(looks(&folder, cx), 0);

    let first = need(cx);
    let second = need(cx);
    settle(cx, Duration::from_secs(60));
    assert_eq!(looks(&folder, cx), 1);
    // Many changes in a row are one look.
    for _ in 0..50 {
        folder.read_with(cx, |folder, _| folder.touch("a"));
    }
    settle(cx, Duration::from_secs(1));
    assert_eq!(looks(&folder, cx), 2);

    drop(first);
    settle(cx, Duration::from_secs(60));
    folder.read_with(cx, |folder, _| folder.touch("a"));
    settle(cx, Duration::from_secs(60));
    assert_eq!(looks(&folder, cx), 3);
    drop(second);
    fs::write(root.join("b"), "").unwrap();
    folder.read_with(cx, |folder, _| folder.touch("b"));
    settle(cx, Duration::from_secs(60));
    assert_eq!(looks(&folder, cx), 3);
    assert!(folder.read_with(cx, |folder, _| folder.task.is_some()));

    // Whoever comes back soon gets what changed. Later the folder is let go.
    let again = need(cx);
    settle(cx, Duration::from_secs(1));
    assert_eq!(looks(&folder, cx), 4);
    let paths = folder.read_with(cx, |folder, _| folder.listing.as_ref().unwrap().paths.len());
    assert_eq!(paths, 2);
    drop(again);
    settle(cx, LINGER);
    settle(cx, LINGER);
    assert!(folder.read_with(cx, |folder, _| folder.task.is_none()));
    assert_ne!(cx.update(|cx| Folder::at(root, cx)), folder);
}

#[test]
fn what_is_ignored_wakes_nobody() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join(".gitignore"), "dist/\n*.log\n").unwrap();
    fs::create_dir(root.join("dist")).unwrap();
    fs::write(root.join("debug.log"), "").unwrap();
    let changes = Changes::new();
    changes.lock().listing = Some(Listing::of(root).unwrap().into());
    changes.add(["dist/x.js", "debug.log", ".git/index"].map(Path::new));
    assert!(!changes.lock().waiting());
    assert!(changes.woken.is_empty());
    changes.add([Path::new("new.ts")]);
    assert!(changes.lock().waiting());
}

/// Waits for the system to name a path. There is no other sign that it won't.
fn heard(changes: &Changes, path: &str) {
    for _ in 0..3000 {
        let noted = changes.lock();
        if noted.anything || noted.paths.contains(Path::new(path)) {
            return;
        }
        drop(noted);
        thread::sleep(Duration::from_millis(10));
    }
    panic!("nobody heard of {path}");
}

/// Linux follows each folder by itself. That way works on a Mac too.
#[test]
fn both_ways_of_watching_hear_of_new_files() {
    for whole in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::create_dir_all(root.join("dist/deep")).unwrap();
        fs::write(root.join(".gitignore"), "dist/\n").unwrap();
        let changes = Changes::new();
        let mut watch = Watch::start_with(root, changes.clone(), whole).unwrap();
        let listing = std::sync::Arc::new(Listing::of(root).unwrap());
        changes.lock().listing = Some(listing.clone());
        watch.cover(Path::new(""), &listing).unwrap();
        changes.take();
        fs::write(root.join("src/deep/a.rs"), "").unwrap();
        heard(&changes, "src/deep/a.rs");
        fs::create_dir(root.join("later")).unwrap();
        heard(&changes, "later");
        watch.cover(Path::new("later"), &listing).unwrap();
        fs::write(root.join("later/b.rs"), "").unwrap();
        heard(&changes, "later/b.rs");
    }
}
