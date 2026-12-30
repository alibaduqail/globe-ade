use crate::git::{
    Area, Change, Kept, Stop, Target, command::text, create, diff, during_turn, keep,
    project::tests::run, since,
};
use std::{ffi::OsStr, fs, path::Path};

fn thread(temp: &Path) -> Target {
    let temp = temp.canonicalize().expect("temp folder");
    let project = temp.join("project");
    fs::create_dir(&project).expect("folder");
    run(&project, &["init", "-q", "-b", "main"]);
    run(&project, &["config", "user.name", "Mira"]);
    run(&project, &["config", "user.email", "mira@example.invalid"]);
    for (name, text) in [("page", "one\ntwo\n"), ("old", "goes\n"), ("same", "x\n")] {
        fs::write(project.join(name), text).expect("write");
    }
    run(&project, &["add", "-A"]);
    run(&project, &["commit", "-qm", "First"]);
    let root = temp.join("copy");
    let tree = create(&project, &root, "task", None, &Stop::default()).expect("copy");
    Target {
        project,
        root,
        tree,
    }
}

fn shown(files: &[Change]) -> Vec<String> {
    let shown = files.iter().map(|file| {
        assert_eq!(file.area, Area::Since);
        let lines = file.lines.expect("text");
        let (path, kind) = (file.path.display(), file.kind);
        format!("{kind} {path} +{} -{}", lines.added, lines.removed)
    });
    shown.collect()
}

/// Whoever sent work back wants to see the answer, and not all of the work again.
#[test]
fn only_what_changed_since_then_is_there_wherever_it_is_now() {
    let temp = tempfile::tempdir().unwrap();
    let thread = thread(temp.path());
    let stores = temp.path().join("kept: \"stores\"");
    let write = |name: &str, text: &str| fs::write(thread.root.join(name), text).unwrap();
    let stop = Stop::default();
    // Before the message: one edit, one new file, and one that is staged.
    write("page", "one\ntwo\nthree\n");
    write("new", "first\n");
    write("same", "y\n");
    run(&thread.root, &["add", "same"]);
    let then = keep(&thread, &stores, "thread", true, &stop).unwrap();
    assert!(since(&thread, &then, &stores, &stop).unwrap().is_empty());

    // After it: more of the same files, one commit, and one file that isn't in Git yet.
    write("page", "one\ntwo\nthree\nfour\n");
    run(&thread.root, &["commit", "-qam", "Some of it"]);
    write("new", "first\nsecond\n");
    fs::remove_file(thread.root.join("old")).unwrap();
    write("later", "x\n");
    let status = || {
        let args = ["status", "--porcelain"].map(OsStr::new);
        text(&thread.root, &args).unwrap()
    };
    let before = status();
    assert!(before.contains("?? later"), "{before}");
    let files = since(&thread, &then, &stores, &stop).unwrap();
    assert_eq!(
        shown(&files),
        [
            "A later +1 -0",
            "M new +1 -0",
            "D old +0 -1",
            "M page +1 -0"
        ]
    );
    let page = files.iter().find(|file| file.path == Path::new("page"));
    let page = diff(&thread, page.unwrap()).unwrap().patch.unwrap();
    assert!(page.contains("\n three\n+four"), "{page}");
    assert!(!page.contains("+three"), "{page}");
    // It looks, and changes nothing. Nothing of it is left once nobody looks.
    assert_eq!(status(), before);
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 2);
    drop(files);
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 1);

    // What a Globe that crashed left goes with the next look.
    fs::create_dir(stores.join(".look-1-0")).unwrap();
    drop(since(&thread, &then, &stores, &stop).unwrap());
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 1);

    // Everything was committed then, so there is no tree of its own.
    run(&thread.root, &["add", "-A"]);
    run(&thread.root, &["commit", "-qm", "All of it"]);
    let then = keep(&thread, &stores, "thread", true, &stop).unwrap();
    write("same", "z\n");
    let files = since(&thread, &then, &stores, &stop).unwrap();
    assert_eq!(shown(&files), ["M same +1 -1"]);
    drop(files);

    // Git ignores it from now on, and nobody deleted it.
    fs::write(thread.root.join(".gitignore"), "log\n").unwrap();
    write("log", "x\n");
    run(&thread.root, &["add", "-f", "log"]);
    let then = keep(&thread, &stores, "thread", true, &stop).unwrap();
    run(&thread.root, &["rm", "-q", "--cached", "log"]);
    let files = since(&thread, &then, &stores, &stop).unwrap();
    assert!(files.is_empty(), "{files:?}");
    drop(files);

    // The files of then are gone, and that is said.
    write("same", "a\n");
    let then = keep(&thread, &stores, "thread", true, &stop).unwrap();
    fs::remove_dir_all(stores.join("thread")).unwrap();
    let why = since(&thread, &then, &stores, &stop).unwrap_err();
    assert!(why.contains("no longer has"), "{why}");
}

#[test]
fn a_saved_turn_excludes_later_edits_and_keeps_its_deletions() {
    let temp = tempfile::tempdir().unwrap();
    let target = thread(temp.path());
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let deep = target.root.join("src/one/two/three/file.rs");
    fs::create_dir_all(deep.parent().unwrap()).unwrap();
    fs::write(&deep, "before\n").unwrap();
    let before = keep(&target, &stores, "thread", true, &stop).unwrap();
    fs::write(&deep, "during\n").unwrap();
    fs::remove_file(target.root.join("old")).unwrap();
    let after = keep(&target, &stores, "thread", false, &stop).unwrap();
    fs::write(&deep, "later\n").unwrap();
    fs::write(target.root.join("old"), "back\n").unwrap();
    fs::write(target.root.join("new"), "later\n").unwrap();
    // A newer snapshot in the same store is no part of this turn.
    keep(&target, &stores, "thread", true, &stop).unwrap();
    fs::write(target.root.join(".gitattributes"), "*.rs -diff\n").unwrap();
    let (files, omitted) = during_turn(&target, &before, &after, &stores, &stop).unwrap();
    assert_eq!(omitted, 0);
    assert_eq!(
        shown(&files),
        ["D old +0 -1", "M src/one/two/three/file.rs +1 -1"]
    );
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 1);
    fs::write(&deep, "later still\n").unwrap();
    let patch = |file| diff(&target, file).unwrap().patch.unwrap();
    assert!(patch(&files[0]).contains("\n-goes\n"));
    assert!(patch(&files[1]).contains("\n-before\n+during\n"));
    assert_eq!(fs::read_to_string(&deep).unwrap(), "later still\n");
    let root = target.root.with_file_name("another");
    let tree = create(&target.project, &root, "another", None, &stop).unwrap();
    let another = Target {
        root,
        tree,
        project: target.project,
    };
    assert!(diff(&another, &files[1]).is_err());
}

#[test]
fn saved_renames_and_patches_stay_in_the_project_subdirectory() {
    let temp = tempfile::tempdir().unwrap();
    let mut target = thread(temp.path());
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let root = &target.root;
    let app = root.join("app");
    target.tree.subdir = "app".into();
    target.project.push("app");
    fs::create_dir(&target.project).unwrap();
    fs::create_dir(&app).unwrap();
    fs::write(app.join("old"), "moves within\n").unwrap();
    fs::write(app.join("leaves"), "moves out\n").unwrap();
    let before = keep(&target, &stores, "thread", true, &stop).unwrap();
    fs::rename(app.join("old"), app.join("renamed")).unwrap();
    fs::rename(app.join("leaves"), root.join("outside")).unwrap();
    fs::rename(root.join("same"), app.join("arrives")).unwrap();
    fs::write(root.join("app-other"), "outside\n").unwrap();
    let after = keep(&target, &stores, "thread", false, &stop).unwrap();
    // The current branch no longer has the subdirectory. Scope must not expand.
    fs::remove_dir_all(&app).unwrap();
    let (files, omitted) = during_turn(&target, &before, &after, &stores, &stop).unwrap();
    // Moves into and out of the project must not expose the other endpoint.
    assert_eq!(omitted, 2);
    assert_eq!(shown(&files), ["R app/renamed +0 -0"]);
    assert_eq!(files[0].from.as_deref(), Some(Path::new("app/old")));
    for file in &files {
        let patch = diff(&target, file).unwrap().patch.unwrap();
        assert!(
            !patch.contains("outside") && !patch.contains("same"),
            "{patch}"
        );
    }
    let mut changed = files[0].clone();
    changed.from = Some("app/../same".into());
    assert!(diff(&target, &changed).is_err());
    changed.from = Some("same".into());
    assert!(diff(&target, &changed).is_err());
}

#[test]
fn clean_snapshots_from_older_builds_stay_at_their_saved_commits() {
    let temp = tempfile::tempdir().unwrap();
    let target = thread(temp.path());
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let saved = || -> Kept {
        let head = text(&target.root, &["rev-parse", "HEAD"].map(OsStr::new)).unwrap();
        serde_json::from_value(serde_json::json!({"head": head, "store": "thread"})).unwrap()
    };
    let before = saved();
    fs::write(target.root.join("same"), "during\n").unwrap();
    run(&target.root, &["commit", "-qam", "Reply"]);
    let after = saved();
    fs::write(target.root.join("same"), "after\n").unwrap();
    run(&target.root, &["commit", "-qam", "Later"]);
    let (files, omitted) = during_turn(&target, &before, &after, &stores, &stop).unwrap();
    assert_eq!(omitted, 0);
    assert_eq!(shown(&files), ["M same +1 -1"]);
    let patch = diff(&target, &files[0]).unwrap().patch.unwrap();
    assert!(patch.contains("\n-x\n+during\n"), "{patch}");
    assert!(!stores.exists());
    let blob = text(&target.root, &["rev-parse", "HEAD:same"].map(OsStr::new)).unwrap();
    for id in ["HEAD".to_owned(), "0".repeat(40), blob] {
        let mut bad = serde_json::to_value(&after).unwrap();
        bad["all"] = serde_json::json!(id);
        let bad = serde_json::from_value(bad).unwrap();
        assert!(during_turn(&target, &before, &bad, &stores, &stop).is_err());
        assert!(during_turn(&target, &bad, &after, &stores, &stop).is_err());
    }
}

#[test]
fn a_missing_or_foreign_store_never_falls_back_to_live_files() {
    let temp = tempfile::tempdir().unwrap();
    let target = thread(temp.path());
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let before = keep(&target, &stores, "thread", true, &stop).unwrap();
    fs::write(target.root.join("page"), "during\n").unwrap();
    let after = keep(&target, &stores, "thread", false, &stop).unwrap();
    let other = keep(&target, &stores, "other", false, &stop).unwrap();
    let compare = || during_turn(&target, &before, &after, &stores, &stop);
    assert_eq!(shown(&compare().unwrap().0), ["M page +1 -2"]);
    let stopped = Stop::default();
    stopped.now();
    assert!(during_turn(&target, &before, &after, &stores, &stopped).is_err());
    assert!(during_turn(&target, &before, &other, &stores, &stop).is_err());
    fs::remove_dir_all(stores.join("thread")).unwrap();
    assert!(compare().is_err());
    assert!(!stores.join("thread").exists());
    std::os::unix::fs::symlink("other", stores.join("thread")).unwrap();
    assert!(compare().is_err());
}

#[test]
fn a_saved_file_deletion_never_includes_files_in_a_replacement_directory() {
    let temp = tempfile::tempdir().unwrap();
    let target = thread(temp.path());
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let before = keep(&target, &stores, "thread", true, &stop).unwrap();
    let page = target.root.join("page");
    fs::remove_file(&page).unwrap();
    fs::create_dir(&page).unwrap();
    fs::write(page.join(".env"), "private value\n").unwrap();
    run(&target.root, &["add", "-f", "page/.env"]);
    let after = keep(&target, &stores, "thread", false, &stop).unwrap();
    let (files, omitted) = during_turn(&target, &before, &after, &stores, &stop).unwrap();
    assert_eq!(omitted, 0);
    assert_eq!(shown(&files), ["D page +0 -2", "A page/.env +1 -0"]);
    let patch = diff(&target, &files[0]).unwrap().patch.unwrap();
    assert!(patch.contains("\n-one\n-two\n"), "{patch}");
    assert!(!patch.contains(".env") && !patch.contains("private value"));
}
