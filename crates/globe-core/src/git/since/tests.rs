use crate::git::{
    Area, Change, Kept, Stop, Target, command::text, create, diff, discard, during_turn, keep,
    project::tests::run, since, stage, turn_patch, unstage,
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

#[test]
fn turn_diff_keeps_both_ends_after_more_edits_and_commits() {
    let temp = tempfile::tempdir().unwrap();
    let thread = thread(temp.path());
    let stores = temp.path().join("kept");
    let root = &thread.root;
    let stop = Stop::default();
    let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
    write("page", "before prompt\n");
    write("unchanged", "mine\n");
    let before = keep(&thread, &stores, "thread", true, &stop).unwrap();
    write("page", "during turn\n");
    run(root, &["commit", "-qam", "During"]);
    fs::remove_file(root.join("old")).unwrap();
    write("added", "not staged\n");
    let after = keep(&thread, &stores, "thread", false, &stop).unwrap();

    write("page", "later commit\n");
    write("old", "recreated\n");
    run(root, &["commit", "-qam", "Later"]);
    write("page", "later index\n");
    run(root, &["add", "page"]);
    write("page", "later file\n");
    write("added", "replaced\n");
    write("only-later", "not part of the turn\n");
    let state = || {
        let read = |args: &[&str]| {
            let args: Vec<_> = args.iter().map(OsStr::new).collect();
            text(root, &args).unwrap()
        };
        (
            read(&["show-ref"]),
            read(&["status", "--porcelain"]),
            read(&["show", ":page"]),
            fs::read(root.join("page")).unwrap(),
            fs::read(root.join("old")).unwrap(),
        )
    };
    let untouched = state();
    let patch = turn_patch(&thread, &before, &after, &stores, false, 16384, &stop).unwrap();
    let patch = String::from_utf8(patch[""].clone()).unwrap();
    assert!(patch.contains("\n-before prompt\n+during turn\n"));
    assert!(patch.contains("+not staged"));
    assert!(patch.contains("-goes"));
    assert!(!patch.contains("later"));
    let (files, omitted) = during_turn(&thread, &before, &after, &stores, &stop).unwrap();
    assert_eq!(omitted, 0);
    assert_eq!(
        shown(&files),
        ["A added +1 -0", "D old +0 -1", "M page +1 -1"]
    );
    let page = &files[2];
    let patch = diff(&thread, page).unwrap().patch.unwrap();
    assert!(
        patch.contains("\n-before prompt\n+during turn\n"),
        "{patch}"
    );
    assert!(
        diff(&thread, &files[0])
            .unwrap()
            .patch
            .unwrap()
            .contains("+not staged")
    );
    assert!(stage(&thread, std::slice::from_ref(page)).is_err());
    assert!(unstage(&thread, std::slice::from_ref(page)).is_err());
    assert!(discard(&thread, page).is_err());
    assert_eq!(state(), untouched);
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 1);
    drop(files);
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 1);
    assert!(
        during_turn(&thread, &after, &after, &stores, &stop)
            .unwrap()
            .0
            .is_empty()
    );
}

#[test]
fn turn_diff_refuses_a_missing_snapshot_and_a_replaced_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let mut thread = thread(temp.path());
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let clean = keep(&thread, &stores, "thread", true, &stop).unwrap();
    fs::write(thread.root.join("page"), "edited\n").unwrap();
    let edited = keep(&thread, &stores, "thread", false, &stop).unwrap();
    let (files, omitted) = during_turn(&thread, &clean, &edited, &stores, &stop).unwrap();
    assert_eq!(omitted, 0);
    assert_eq!(shown(&files), ["M page +1 -2"]);
    fs::remove_dir_all(stores.join("thread")).unwrap();
    assert!(during_turn(&thread, &clean, &edited, &stores, &stop).is_err());
    assert!(during_turn(&thread, &edited, &clean, &stores, &stop).is_err());
    assert!(turn_patch(&thread, &clean, &edited, &stores, true, 512, &stop).is_err());
    assert!(!stores.join("thread").exists());
    thread.root = thread.project.clone();
    assert!(during_turn(&thread, &clean, &clean, &stores, &stop).is_err());
    assert!(turn_patch(&thread, &clean, &clean, &stores, true, 512, &stop).is_err());
    assert!(diff(&thread, &files[0]).is_err());
}

#[test]
fn a_saved_patch_stays_in_the_selected_subfolder_after_it_disappears() {
    let temp = tempfile::tempdir().unwrap();
    let mut thread = thread(temp.path());
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let folder = "scope[1]";
    thread.tree.subdir = folder.into();
    thread.project.push(folder);
    fs::create_dir(&thread.project).unwrap();
    let selected = thread.root.join(folder);
    let sibling = thread.root.join("scope1");
    fs::create_dir(&selected).unwrap();
    fs::create_dir(&sibling).unwrap();
    fs::write(selected.join("page"), "before\n").unwrap();
    let before = keep(&thread, &stores, "parent", true, &stop).unwrap();
    fs::write(selected.join("page"), "after\n").unwrap();
    fs::write(sibling.join("secret"), "outside\n").unwrap();
    fs::write(thread.root.join("page"), "outside root\n").unwrap();
    let after = keep(&thread, &stores, "child", false, &stop).unwrap();
    fs::remove_dir_all(&selected).unwrap();
    let patch = turn_patch(&thread, &before, &after, &stores, false, 8192, &stop).unwrap();
    let patch = String::from_utf8(patch[""].clone()).unwrap();
    assert!(patch.starts_with("diff --git a/page b/page\n"), "{patch}");
    assert!(patch.contains("-before\n+after\n"), "{patch}");
    assert!(
        !patch.contains("outside") && !patch.contains("secret"),
        "{patch}"
    );
    assert!(!selected.exists());
}

#[test]
fn saved_patches_ignore_replacement_refs_and_never_run_repository_diff_drivers() {
    let temp = tempfile::tempdir().unwrap();
    let thread = thread(temp.path());
    let root = &thread.root;
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let before = keep(&thread, &stores, "thread", true, &stop).unwrap();
    fs::write(root.join("page"), "changed\n").unwrap();
    run(root, &["commit", "-qam", "Change"]);
    let after = keep(&thread, &stores, "thread", false, &stop).unwrap();
    let original = before.primary.saved_tree().unwrap();
    let replacement = after.primary.saved_tree().unwrap();
    run(root, &["replace", &original, &replacement]);
    let driver = root.join("driver");
    globe_testing::script(
        &driver,
        "#!/bin/sh\ntouch ran-driver\nprintf 'private output'\n",
    );
    fs::write(root.join(".gitattributes"), "page diff=private\n").unwrap();
    for key in [
        "diff.external",
        "diff.private.textconv",
        "diff.private.command",
    ] {
        run(root, &["config", key, driver.to_str().unwrap()]);
    }
    let patch = turn_patch(&thread, &before, &after, &stores, false, 8192, &stop).unwrap();
    let patch = String::from_utf8(patch[""].clone()).unwrap();
    assert!(patch.contains("\n-one\n-two\n+changed\n"), "{patch}");
    assert!(!root.join("ran-driver").exists());
    assert!(!patch.contains("private"));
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
fn a_live_review_can_start_at_a_checkpoint_saved_before_repository_identities() {
    let temp = tempfile::tempdir().unwrap();
    let target = thread(temp.path());
    let stores = temp.path().join("kept");
    let older: Kept = serde_json::from_value(serde_json::json!({
        "head": target.tree.start, "store": "parent"
    }))
    .unwrap();
    fs::write(target.root.join("same"), "edited today\n").unwrap();
    let files = since(&target, &older, &stores, &Stop::default()).unwrap();
    assert_eq!(shown(&files), ["M same +1 -1"]);
    let patch = diff(&target, &files[0]).unwrap().patch.unwrap();
    assert!(patch.contains("\n-x\n+edited today\n"));
    assert!(older.verify_clean_checkout(&target).is_err());
}

#[test]
fn saved_reviews_hide_links_even_if_the_current_file_is_regular() {
    let temp = tempfile::tempdir().unwrap();
    let target = thread(temp.path());
    let stores = temp.path().join("kept");
    let stop = Stop::default();
    let before = keep(&target, &stores, "thread", true, &stop).unwrap();
    let link = target.root.join("link");
    std::os::unix::fs::symlink("private", &link).unwrap();
    fs::write(target.root.join("same"), "shown\n").unwrap();
    let after = keep(&target, &stores, "thread", false, &stop).unwrap();
    fs::remove_file(&link).unwrap();
    fs::write(&link, "not a link now\n").unwrap();
    let (files, omitted) = during_turn(&target, &before, &after, &stores, &stop).unwrap();
    assert_eq!(omitted, 1);
    assert_eq!(shown(&files), ["M same +1 -1"]);
    let patch = diff(&target, &files[0]).unwrap().patch.unwrap();
    assert!(patch.contains("+shown") && !patch.contains("private"));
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
