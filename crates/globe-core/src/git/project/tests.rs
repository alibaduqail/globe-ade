use super::{bring_home, git, init, installed, standing, text};
use crate::git::{Merged, Stop, Target, changes, create, outside, take_back};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    thread,
    time::Duration,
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

pub(in crate::git) fn run(dir: &Path, args: &[&str]) {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    git(dir, &args).unwrap();
}

/// A website with one committed page, and a thread's copy of it.
pub(in crate::git) fn website(temp: &Path) -> (PathBuf, Target) {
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
fn changing_the_thread_branch_at_the_same_commit_stops_before_staging() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    fs::write(target.root.join("index.html"), "reviewed").unwrap();
    let work = changes(&target).unwrap();
    run(&target.root, &["switch", "-c", "other"]);

    assert!(bring_home(&target, &work, "New look", &Stop::default()).is_err());
    let now = changes(&target).unwrap();
    assert_eq!(now.head, work.head);
    assert_eq!(now.files, work.files);
    assert_eq!(
        fs::read_to_string(project.join("index.html")).unwrap(),
        "old"
    );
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

/// Adds all of a thread's work, and says how to take it back.
pub(in crate::git) fn add(target: &Target, message: &str) -> Option<Merged> {
    let work = changes(target).unwrap();
    let brought = bring_home(target, &work, message, &Stop::default());
    brought.unwrap().merged
}

/// Why it can't be taken back. The project has to stay as it is.
fn refused(project: &Path, merged: &Merged) -> String {
    let state = |args: &[&str]| {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        text(project, &args).unwrap()
    };
    let now = || {
        (
            state(&["rev-parse", "HEAD"]),
            state(&["status", "--short", "--ignored"]),
        )
    };
    let before = now();
    let why = take_back(merged, &Stop::default()).unwrap_err();
    assert_eq!(now(), before, "{why}");
    why
}

/// One thread is added while the user takes another one back.
#[test]
fn taking_back_looks_again_once_nobody_else_changes_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    fs::write(target.root.join("index.html"), "new").unwrap();
    let merged = add(&target, "New").unwrap();
    let busy = fs::File::open(project.join(".git")).unwrap();
    busy.lock().unwrap();
    let undo = thread::spawn(move || take_back(&merged, &Stop::default()));
    // Long enough for it to have looked, if it did that before it waited.
    thread::sleep(Duration::from_millis(300));
    run(
        &project,
        &["commit", "--allow-empty", "-m", "Another thread"],
    );
    drop(busy);
    let why = undo.join().unwrap().unwrap_err();
    assert!(why.contains("newer commits"), "{why}");
}

#[test]
fn taking_back_loses_nothing_that_git_does_not_know_or_that_is_staged() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    // The thread takes a file out of Git, and the user writes their own.
    fs::write(target.root.join(".gitignore"), "index.html\ndata\n").unwrap();
    run(&target.root, &["rm", "-q", "--cached", "index.html"]);
    fs::remove_file(target.root.join("index.html")).unwrap();
    let merged = add(&target, "Ignore the page").unwrap();
    assert!(!project.join("index.html").exists());
    fs::write(project.join("index.html"), "a key").unwrap();
    let why = refused(&project, &merged);
    assert!(
        why.contains("files of its own") && why.contains("index.html"),
        "{why}"
    );
    fs::remove_file(project.join("index.html")).unwrap();

    fs::write(project.join("mine.txt"), "one").unwrap();
    run(&project, &["add", "mine.txt"]);
    fs::write(project.join("mine.txt"), "two").unwrap();
    let why = refused(&project, &merged);
    assert!(
        why.contains("staged changes") && why.contains("mine.txt"),
        "{why}"
    );
    run(&project, &["reset", "-q"]);
    take_back(&merged, &Stop::default()).unwrap();
    let read = |name: &str| fs::read_to_string(project.join(name)).unwrap();
    assert_eq!(
        (read("index.html"), read("mine.txt")),
        ("old".into(), "two".into())
    );
}

#[test]
fn what_others_have_or_build_on_is_not_taken_back() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let origin = temp.path().join("origin");
    run(
        &project,
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    run(
        &project,
        &["remote", "add", "team/up", origin.to_str().unwrap()],
    );
    fs::write(target.root.join("index.html"), "new").unwrap();
    let merged = add(&target, "New").unwrap();
    // This is only the thread, wherever it went.
    run(&target.root, &["push", "-q", "team/up", "globe/x"]);
    run(&project, &["branch", "another"]);
    let why = refused(&project, &merged);
    assert!(why.contains("another started from this"), "{why}");
    run(&project, &["branch", "-D", "another"]);
    let base = target.tree.base.clone().unwrap();
    run(
        &project,
        &["push", "-q", "team/up", &format!("{base}:production")],
    );
    let why = refused(&project, &merged);
    assert!(why.contains("pushed to team/up/production"), "{why}");
    run(&project, &["push", "-q", "team/up", ":production"]);
    // Without the thread, nothing else has the work.
    let root = target.root.to_str().unwrap();
    run(&project, &["worktree", "remove", root]);
    run(&project, &["branch", "-D", "globe/x"]);
    let why = refused(&project, &merged);
    assert!(why.contains("the only place that has this work"), "{why}");
}

/// Such as one that installs something and commits a lock file.
#[test]
fn a_hook_that_goes_on_from_the_merge_leaves_no_way_back() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    fs::write(target.root.join("index.html"), "new").unwrap();
    let hooks = project.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    globe_testing::script(
        &hooks.join("post-merge"),
        "#!/bin/sh\ngit commit -q --allow-empty -m 'By the user'\n",
    );
    assert_eq!(add(&target, "New"), None);
    assert_eq!(
        fs::read_to_string(project.join("index.html")).unwrap(),
        "new"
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
    let bring = |message: &str| add(&target, message).unwrap();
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
    assert!(why.contains("You changed index.html since"), "{why}");
    assert_eq!(read("index.html").as_deref(), Some("edited since"));
    // Its commit.
    run(&project, &["commit", "-am", "By the user"]);
    let why = take_back(&merged, &stop).unwrap_err();
    assert!(why.contains("newer commits"), "{why}");

    // Others may have it.
    fs::write(target.root.join("more.html"), "x").unwrap();
    let base = target.tree.base.clone().unwrap();
    run(&target.root, &["merge", &base]);
    let merged = bring("More");
    let origin = temp.path().join("origin");
    run(&project, &["init", "--bare", origin.to_str().unwrap()]);
    run(
        &project,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    run(&project, &["push", "origin", &base]);
    let why = take_back(&merged, &stop).unwrap_err();
    assert!(why.contains(&format!("pushed to origin/{base}")), "{why}");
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
    let missing = || {
        let missing = outside(&target, &changes(&target).unwrap()).unwrap();
        assert!(!missing.taken_out);
        missing.files
    };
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
    // The project changes the same file elsewhere, and its branch gets a new name.
    fs::write(project.join("about.html"), "more\n1\n2\n3\n4\nfoot").unwrap();
    run(&project, &["commit", "-qam", "Longer"]);
    let base = target.tree.base.clone().unwrap();
    run(&target.root, &["merge", "-q", "-X", "theirs", &base]);
    fs::write(target.root.join("about.html"), "MORE\n1\n2\n3\n4\nfoot").unwrap();
    run(&target.root, &["commit", "-qam", "Louder"]);
    assert_eq!(missing(), 1);
    run(&project, &["merge", "-q", "--squash", &target.tree.branch]);
    run(&project, &["commit", "-qm", "Louder too"]);
    fs::write(project.join("about.html"), "MORE\n1\n2\n3\n4\nFOOT").unwrap();
    run(&project, &["commit", "-qam", "And on"]);
    assert_eq!(missing(), 0);
    run(&project, &["branch", "-m", "trunk"]);
    assert_eq!(missing(), 0);
    fs::write(target.root.join("index.html"), "and on").unwrap();
    assert_eq!(missing(), 1);
    // Another thread brought the same edit, and the same new file.
    fs::write(target.root.join("new page.html"), "x").unwrap();
    assert_eq!(missing(), 2);
    for (name, text) in [("index.html", "and on"), ("new page.html", "x")] {
        fs::write(project.join(name), text).unwrap();
    }
    run(&project, &["add", "."]);
    run(&project, &["commit", "-qm", "From another thread"]);
    assert_eq!(missing(), 0);
    fs::write(target.root.join("new page.html"), "y").unwrap();
    assert_eq!(missing(), 1);
}

/// Git takes it for merged from then on, so nobody would hear of it again.
#[test]
fn work_that_the_project_took_out_again_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let missing = || outside(&target, &changes(&target).unwrap()).unwrap();
    fs::write(target.root.join("index.html"), "new").unwrap();
    fs::write(target.root.join("about.html"), "x").unwrap();
    add(&target, "New").unwrap();
    assert_eq!(missing().files, 0);
    // Somebody goes on from there, which takes nothing out.
    fs::write(project.join("index.html"), "newer").unwrap();
    run(&project, &["commit", "-qam", "Newer"]);
    assert_eq!(missing().files, 0);
    run(&project, &["revert", "--no-edit", "HEAD"]);
    run(&project, &["revert", "--no-edit", &target.tree.branch]);
    assert_eq!((missing().files, missing().taken_out), (2, true));
    // The agent brings it back as Globe asks it to.
    let base = target.tree.base.clone().unwrap();
    run(&target.root, &["merge", "-q", &base]);
    run(&target.root, &["revert", "--no-edit", "HEAD"]);
    assert_eq!((missing().files, missing().taken_out), (2, false));
    add(&target, "Once more").unwrap();
    assert_eq!(missing().files, 0);
    assert_eq!(fs::read_to_string(project.join("about.html")).unwrap(), "x");
}

/// What the user typed is what the project's history says.
#[test]
fn the_words_for_a_change_are_kept_when_the_agent_committed_already() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let last = || text(&project, &["log", "-1", "--format=%s"].map(OsStr::new)).unwrap();
    let count = || {
        let count = ["rev-list", "--count", "HEAD"].map(OsStr::new);
        text(&project, &count).unwrap().parse::<usize>().unwrap()
    };
    fs::write(target.root.join("index.html"), "new").unwrap();
    let before = count();
    add(&target, "Say it in one commit").unwrap();
    assert_eq!(
        (last(), count() - before),
        ("Say it in one commit".into(), 1)
    );
    fs::write(target.root.join("index.html"), "newer").unwrap();
    run(&target.root, &["commit", "-qam", "wip"]);
    let merged = add(&target, "Log every order").unwrap();
    assert_eq!(last(), "Log every order");
    take_back(&merged, &Stop::default()).unwrap();
    // With more on top, both are there under those words.
    fs::write(target.root.join("about.html"), "x").unwrap();
    add(&target, "Log every order, too").unwrap();
    assert_eq!(last(), "Log every order, too");
}

#[test]
fn a_hook_that_changes_the_committed_tree_or_branch_keeps_the_commit_in_the_thread() {
    for (hook, script) in [
        (
            "pre-commit",
            "echo built > report.txt && git add -- report.txt",
        ),
        (
            "pre-commit",
            "echo formatted > index.html && git add -- index.html",
        ),
        ("post-commit", "git switch -q -c other"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (project, target) = website(temp.path());
        let hooks = project.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        globe_testing::script(&hooks.join(hook), &format!("#!/bin/sh\n{script}\n"));
        fs::write(target.root.join("index.html"), "reviewed").unwrap();
        let work = changes(&target).unwrap();
        assert!(bring_home(&target, &work, "New look", &Stop::default()).is_err());
        assert_eq!(
            text(&project, &["rev-parse", "HEAD"].map(OsStr::new)).unwrap(),
            work.head
        );
        assert_eq!(
            fs::read_to_string(project.join("index.html")).unwrap(),
            "old"
        );
        assert!(!project.join("report.txt").exists());
        let next = changes(&target).unwrap();
        assert_ne!(next.head, work.head);
        bring_home(&target, &next, "New look", &Stop::default()).expect("reviewed again");
        for name in ["index.html", "report.txt"] {
            assert_eq!(
                fs::read(project.join(name)).ok(),
                fs::read(target.root.join(name)).ok()
            );
        }
    }
}

/// Such as a report of the tests, or a file that a formatter changed without staging it.
#[test]
fn a_file_that_a_hook_writes_stays_out_and_holds_nothing_up() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let hooks = project.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    globe_testing::script(
        &hooks.join("pre-commit"),
        "#!/bin/sh\necho ran >> report.txt\n",
    );
    for (round, text) in ["new", "newer"].into_iter().enumerate() {
        fs::write(target.root.join("index.html"), text).unwrap();
        let work = changes(&target).unwrap();
        let brought = bring_home(&target, &work, "New look", &Stop::default()).unwrap();
        assert!(brought.merged.is_some());
        assert_eq!(brought.left, [Path::new("report.txt")]);
        let page = fs::read_to_string(project.join("index.html")).unwrap();
        assert_eq!(page, text);
        // The user is asked about the first report with the second round.
        assert_eq!(project.join("report.txt").exists(), round > 0);
    }
}
