use super::{bring_home, git, init, installed, standing};
use crate::git::{Stop, Target, changes, create};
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

#[test]
fn work_that_changed_or_would_meet_the_users_own_edits_stays_out() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    fs::write(target.root.join("index.html"), "new").unwrap();
    let work = changes(&target).unwrap();
    let bring = || bring_home(&target, &work, "New look", &Stop::default()).unwrap_err();

    fs::write(project.join("prices.txt"), "mine").unwrap();
    assert!(bring().contains("prices.txt"));
    assert_eq!(changes(&target).unwrap(), work, "nothing was committed");
    fs::remove_file(project.join("prices.txt")).unwrap();

    run(&project, &["switch", "-c", "other"]);
    assert!(bring().contains("other"));
    run(&project, &["switch", "-"]);

    fs::write(target.root.join("late.html"), "after the question").unwrap();
    assert!(bring().contains("changed while"));
    assert_eq!(
        fs::read_to_string(project.join("index.html")).unwrap(),
        "old"
    );
}
