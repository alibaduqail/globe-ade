use super::{bring_home, git, init, installed, standing, text};
use crate::git::{Stop, Target, changes, create, outside, take_back};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

#[test]
fn a_new_project_can_give_a_thread_a_copy_at_once() {
    assert!(installed());
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let project = root.join("Bakery");
    fs::create_dir(&project).unwrap();
    init(&project).unwrap();
    fs::write(project.join(".DS_Store"), "finder").unwrap();
    let now = standing(&project).unwrap();
    assert!(now.uncommitted.is_empty());
    let tree = create(
        &project,
        &root.join("copy"),
        "globe/x",
        None,
        &Stop::default(),
    )
    .unwrap();
    assert_eq!(tree.base, now.branch);
}

#[test]
fn a_file_counts_once_however_it_was_changed() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().canonicalize().unwrap();
    init(&project).unwrap();
    fs::write(project.join("page.html"), "one").unwrap();
    run(&project, &["add", "page.html"]);
    fs::write(project.join("page.html"), "two").unwrap();
    fs::write(project.join("notes.txt"), "new").unwrap();
    let names = ["notes.txt", "page.html"].map(|name| Path::new(name).to_owned());
    assert_eq!(standing(&project).unwrap().uncommitted, names);
}

fn run(dir: &Path, args: &[&str]) {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    git(dir, &args).unwrap();
}

/// A website with one committed page, and a thread's copy of it.
fn website(temp: &Path) -> (PathBuf, Target) {
    let root = temp.canonicalize().unwrap();
    let project = root.join("bakery");
    fs::create_dir(&project).unwrap();
    init(&project).unwrap();
    for (key, value) in [
        ("user.name", "Mira"),
        ("user.email", "mira@example.invalid"),
    ] {
        run(&project, &["config", key, value]);
    }
    fs::write(project.join("index.html"), "old").unwrap();
    run(&project, &["add", "."]);
    run(&project, &["commit", "-m", "Page"]);
    let copy = root.join("copy");
    let tree = create(&project, &copy, "globe/x", None, &Stop::default()).unwrap();
    let target = Target {
        project: project.clone(),
        root: copy,
        tree,
    };
    (project, target)
}

#[test]
fn everything_a_thread_did_comes_into_the_project_in_one_go() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    fs::write(target.root.join("about.html"), "committed").unwrap();
    run(&target.root, &["add", "."]);
    run(&target.root, &["commit", "-m", "By the agent"]);
    fs::write(target.root.join("index.html"), "staged").unwrap();
    run(&target.root, &["add", "."]);
    fs::write(target.root.join("index.html"), "new").unwrap();
    fs::write(target.root.join("style.css"), "added").unwrap();
    let work = changes(&target).unwrap();
    bring_home(&target, &work, "New look", &Stop::default()).unwrap();
    for (file, text) in [
        ("index.html", "new"),
        ("style.css", "added"),
        ("about.html", "committed"),
    ] {
        assert_eq!(fs::read_to_string(project.join(file)).unwrap(), text);
    }
    assert!(changes(&target).unwrap().merged);
    // More work after that comes along the same way.
    fs::write(target.root.join("index.html"), "newer").unwrap();
    let work = changes(&target).unwrap();
    bring_home(&target, &work, "Again", &Stop::default()).unwrap();
    assert_eq!(
        fs::read_to_string(project.join("index.html")).unwrap(),
        "newer"
    );
}

/// Git lists a file that was moved and edited as two changes, and as one once
/// both are staged.
#[test]
fn a_file_that_was_moved_and_edited_comes_along_at_the_first_try() {
    let text: String = (0..20).map(|i| format!("line {i}\n")).collect();
    for staged in [&[][..], &["old.ts"], &["new.ts"]] {
        let temp = tempfile::tempdir().unwrap();
        let (project, target) = website(temp.path());
        fs::write(target.root.join("old.ts"), &text).unwrap();
        run(&target.root, &["add", "."]);
        run(&target.root, &["commit", "-m", "By the agent"]);
        fs::rename(target.root.join("old.ts"), target.root.join("new.ts")).unwrap();
        fs::write(target.root.join("new.ts"), format!("{text}one more\n")).unwrap();
        for file in staged {
            run(&target.root, &["add", "-A", file]);
        }
        let work = changes(&target).unwrap();
        bring_home(&target, &work, "Rename", &Stop::default()).unwrap();
        let page = fs::read_to_string(project.join("new.ts")).unwrap();
        assert!(page.ends_with("one more\n") && !project.join("old.ts").exists());
    }
}

#[test]
fn a_file_staged_behind_the_question_stays_out() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    fs::write(target.root.join("about.html"), "seen").unwrap();
    run(&target.root, &["add", "."]);
    run(&target.root, &["commit", "-m", "By the agent"]);
    fs::write(target.root.join("index.html"), "new").unwrap();
    let work = changes(&target).unwrap();
    // The list has this path already, for what is committed.
    fs::write(target.root.join("about.html"), "not seen").unwrap();
    run(&target.root, &["add", "about.html"]);
    let why = bring_home(&target, &work, "New look", &Stop::default()).unwrap_err();
    assert!(why.contains("changed while"), "{why}");
    assert!(!project.join("about.html").exists());
}

#[test]
fn work_that_changed_or_would_meet_the_users_own_edits_stays_out() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    fs::write(target.root.join("index.html"), "new").unwrap();
    fs::create_dir(target.root.join("shop")).unwrap();
    fs::write(target.root.join("shop/prices.txt"), "theirs").unwrap();
    let work = changes(&target).unwrap();
    let bring = || bring_home(&target, &work, "New look", &Stop::default());
    let read = |file: &str| fs::read_to_string(project.join(file)).unwrap();
    let refused = |named: &str| {
        let why = bring().unwrap_err();
        assert!(why.contains(named), "{why}");
        assert_eq!(changes(&target).unwrap(), work, "nothing was committed");
        assert_eq!(read("index.html"), "old");
    };

    // An edit of a file that Git knows, also of one the thread left alone.
    fs::write(project.join("index.html"), "mine").unwrap();
    let why = bring().unwrap_err();
    assert!(why.contains("aren’t committed in Git: index.html"), "{why}");
    assert_eq!(changes(&target).unwrap(), work, "nothing was committed");
    assert_eq!(read("index.html"), "mine");
    run(&project, &["restore", "index.html"]);

    // A file of the user's own where a new one would go, also one that Git ignores.
    fs::create_dir(project.join("shop")).unwrap();
    fs::write(project.join("shop/prices.txt"), "mine").unwrap();
    refused("shop/prices.txt");
    let ignore = project.join(".gitignore");
    fs::write(&ignore, "shop\n.gitignore\n").unwrap();
    assert!(standing(&project).unwrap().uncommitted.is_empty());
    refused("shop/prices.txt");
    assert_eq!(read("shop/prices.txt"), "mine");
    fs::remove_dir_all(project.join("shop")).unwrap();
    fs::write(project.join("shop"), "a file where a folder has to be").unwrap();
    refused("shop");
    assert_eq!(read("shop"), "a file where a folder has to be");
    fs::remove_file(project.join("shop")).unwrap();

    run(&project, &["switch", "-c", "other"]);
    refused("other");
    run(&project, &["switch", "-"]);

    fs::write(target.root.join("late.html"), "after the question").unwrap();
    assert!(bring().unwrap_err().contains("changed while"));
    assert_eq!(read("index.html"), "old");
    fs::remove_file(target.root.join("late.html")).unwrap();

    // Files of the user's own that nothing touches stay as they are.
    fs::write(&ignore, "secret.env\n").unwrap();
    for (file, text) in [("shopping.txt", "milk"), ("secret.env", "key")] {
        fs::write(project.join(file), text).unwrap();
    }
    let work = changes(&target).unwrap();
    bring_home(&target, &work, "New look", &Stop::default()).unwrap();
    assert_eq!(read("index.html"), "new");
    assert_eq!(read("shop/prices.txt"), "theirs");
    assert_eq!(
        (read("shopping.txt"), read("secret.env")),
        ("milk".into(), "key".into())
    );
}

/// The thread keeps its commit, so it can be added again.
#[test]
fn what_was_added_can_be_taken_back_until_something_would_be_lost() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let read = |name: &str| fs::read_to_string(project.join(name)).ok();
    let head = |dir: &Path| text(dir, &["rev-parse", "HEAD"].map(OsStr::new)).unwrap();
    let stop = Stop::default();
    fs::write(target.root.join("index.html"), "new").unwrap();
    fs::write(target.root.join("about.html"), "added").unwrap();
    // The user's own files stay, known to Git or not.
    fs::write(project.join("notes.txt"), "mine").unwrap();
    let before = head(&project);
    let bring = |message: &str| {
        let work = changes(&target).unwrap();
        bring_home(&target, &work, message, &stop).unwrap()
    };
    let merged = bring("A new page");
    assert_eq!(read("index.html").as_deref(), Some("new"));
    take_back(&merged, &stop).unwrap();
    assert_eq!(head(&project), before);
    assert_eq!(read("index.html").as_deref(), Some("old"));
    assert_eq!(read("about.html"), None);
    assert_eq!(read("notes.txt").as_deref(), Some("mine"));
    let work = changes(&target).unwrap();
    assert!(!work.merged && work.files.len() == 2, "{work:?}");

    // An edit to a file that came with it.
    let merged = bring("Again");
    fs::write(project.join("index.html"), "edited since").unwrap();
    let why = take_back(&merged, &stop).unwrap_err();
    assert!(why.contains("Nothing was taken back"), "{why}");
    assert_eq!(read("index.html").as_deref(), Some("edited since"));
    // Its commit.
    run(&project, &["commit", "-am", "By the user"]);
    let why = take_back(&merged, &stop).unwrap_err();
    assert!(why.contains("newer commits"), "{why}");

    // Others may have it.
    fs::write(target.root.join("more.html"), "x").unwrap();
    run(&target.root, &["merge", "main"]);
    let merged = bring("More");
    let origin = temp.path().join("origin");
    run(&project, &["init", "--bare", origin.to_str().unwrap()]);
    run(
        &project,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    let base = target.tree.base.clone().unwrap();
    run(&project, &["push", "origin", &base]);
    let why = take_back(&merged, &stop).unwrap_err();
    assert!(why.contains("was pushed"), "{why}");
    assert!(read("more.html").is_some());
    run(&project, &["switch", "-c", "other"]);
    let why = take_back(&merged, &stop).unwrap_err();
    assert!(why.contains("another branch"), "{why}");
}

/// GitHub can put a branch into the base as one new commit.
#[test]
fn work_counts_as_missing_until_the_project_has_the_same_files() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let missing = || outside(&target, &changes(&target).unwrap()).unwrap();
    assert_eq!(missing(), 0);
    fs::write(target.root.join("index.html"), "new").unwrap();
    assert_eq!(missing(), 1);
    run(&target.root, &["commit", "-am", "One"]);
    fs::write(target.root.join("about.html"), "more").unwrap();
    // One is committed and changed again, which is still one file.
    fs::write(target.root.join("index.html"), "newer").unwrap();
    assert_eq!(missing(), 2);
    run(&target.root, &["add", "."]);
    run(&target.root, &["commit", "-m", "Two"]);
    assert_eq!(missing(), 2);
    run(&project, &["merge", "--squash", &target.tree.branch]);
    run(&project, &["commit", "-m", "Both at once"]);
    assert!(!changes(&target).unwrap().merged);
    assert_eq!(missing(), 0);
    fs::write(target.root.join("index.html"), "and on").unwrap();
    assert_eq!(missing(), 1);
}
