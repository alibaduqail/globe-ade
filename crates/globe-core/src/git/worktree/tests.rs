use super::{Target, create, discover, merge, text, validate};
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    thread,
};
use tempfile::{TempDir, tempdir};

fn git(dir: &Path, args: &[&str]) -> String {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    text(dir, &args).expect("git fixture command")
}

fn commit(root: &Path, path: &str, contents: &str) {
    fs::write(root.join(path), contents).expect("write file");
    git(root, &["add", "--", path]);
    git(root, &["commit", "-m", contents]);
}

fn project(temp: &TempDir) -> PathBuf {
    let root = temp
        .path()
        .canonicalize()
        .expect("temp folder")
        .join("original project");
    fs::create_dir_all(root.join("src")).expect("folder");
    git(&root, &["init", "-b", "main"]);
    for (key, value) in [
        ("user.email", "test@example.invalid"),
        ("user.name", "Globe"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(&root, &["config", key, value]);
    }
    commit(&root, "src/file", "initial");
    root
}

fn start(project: &Path, name: &str) -> Target {
    let root = project.with_file_name("threads").join(name);
    let tree = create(project, &root, name, None).expect("worktree");
    Target {
        project: project.to_owned(),
        root,
        tree,
    }
}

#[test]
fn discovery_distinguishes_plain_unborn_broken_and_detached() {
    let temp = tempdir().expect("temp");
    let dir = temp.path();
    assert_eq!(discover(dir).expect("plain"), None);
    fs::create_dir(dir.join(".git")).expect("malformed");
    assert!(discover(dir).is_err());
    git(dir, &["init", "-b", "main"]);
    assert!(discover(dir).is_err());

    let other = tempdir().expect("temp");
    let original = project(&other);
    git(&original, &["switch", "--detach"]);
    let repo = discover(&original).expect("discovery").expect("Git");
    assert_eq!(repo.branch, None);
    assert_eq!(repo.branches, ["main"]);
    let detached = start(&original, "task");
    assert_eq!(detached.tree.base, None);
    assert_eq!(detached.tree.start, repo.head);
    assert!(merge(&detached, &git(&detached.root, &["rev-parse", "HEAD"])).is_err());
}

#[test]
fn threads_edit_the_same_path_without_touching_the_dirty_original() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    fs::write(original.join("src/file"), "uncommitted").expect("edit");
    let repo = discover(&original).expect("discovery").expect("Git");
    assert!(repo.dirty);
    let one = start(&original, "globe/one");
    let two = start(&original, "globe/two");
    assert_eq!(one.tree.base.as_deref(), Some("main"));
    assert_eq!(one.tree.start, repo.head);
    for (target, contents) in [(&one, "one"), (&two, "two")] {
        let file = validate(target).expect("cwd").join("src/file");
        assert_eq!(fs::read_to_string(&file).expect("read"), "initial");
        fs::write(&file, contents).expect("edit");
    }
    for (root, expected) in [
        (&original, "uncommitted"),
        (&one.root, "one"),
        (&two.root, "two"),
    ] {
        assert_eq!(
            fs::read_to_string(root.join("src/file")).expect("read"),
            expected
        );
    }
}

#[test]
fn invalid_project_or_occupied_destination_cannot_create_a_branch() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let nested = original.join("src");
    fs::create_dir(nested.join(".git")).expect("broken nested repository");
    assert!(discover(&nested).is_err());
    let root = original.with_file_name("occupied");
    assert!(create(&nested, &root, "task", None).is_err());
    fs::create_dir(&root).expect("occupied folder");
    fs::write(root.join("local"), "keep").expect("local file");
    assert!(create(&original, &root, "task", None).is_err());
    assert_eq!(
        fs::read_to_string(root.join("local")).expect("read"),
        "keep"
    );
    assert_eq!(
        git(&original, &["branch", "--format=%(refname:short)"]),
        "main"
    );
}

#[test]
fn a_failed_worktree_says_why_and_can_be_tried_again() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    git(&original, &["branch", "kept"]);
    let blocker = original.join(".git/worktrees");
    fs::write(&blocker, "").expect("a file where Git needs a folder");
    let root = original.with_file_name("threads").join("task");
    for name in ["task", "kept"] {
        let error = create(&original, &root, name, None).expect_err("no worktree");
        assert!(error.starts_with("fatal: "), "{error}");
    }
    // What Git began is gone, and a branch that was there before is not.
    assert_eq!(
        git(&original, &["for-each-ref", "--format=%(refname:short)"]),
        "kept\nmain"
    );
    fs::remove_file(&blocker).expect("repair");
    start(&original, "task");
}

#[test]
fn exact_local_base_and_project_subfolder_survive_reopen() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let folder = original.join("src");
    let root = original.with_file_name("thread");
    git(&original, &["branch", "release"]);
    commit(&original, "src/file", "new");
    git(&original, &["tag", "release"]);
    git(&original, &["tag", "tag-only"]);
    for base in ["tag-only", "main~1", "missing", "HEAD", "-D"] {
        assert!(create(&folder, &root, "task", Some(base)).is_err());
    }
    for name in ["main", "bad name", "-D", "@{-1}"] {
        assert!(create(&folder, &root, name, None).is_err());
    }
    assert!(!root.exists());
    let tree = create(&folder, &root, "task", Some("release")).expect("create");
    let mut target = Target {
        project: folder,
        root,
        tree,
    };
    assert_eq!(target.tree.base.as_deref(), Some("release"));
    let cwd = validate(&target).expect("cwd");
    assert_eq!(cwd, target.root.join("src"));
    assert_eq!(
        fs::read_to_string(cwd.join("file")).expect("read"),
        "initial"
    );
    assert!(merge(&target, &git(&target.root, &["rev-parse", "HEAD"])).is_err());
    target.tree.subdir = "../original project/src".into();
    assert!(validate(&target).is_err());
    target.tree.subdir = "src".into();
    fs::rename(&cwd, target.root.join("moved")).expect("move");
    symlink(&target.project, &cwd).expect("symlink");
    assert!(validate(&target).is_err());
}

#[test]
fn missing_swapped_or_unregistered_checkout_never_falls_back() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let mut task = start(&original, "task");
    let other = tempdir().expect("temp");
    let foreign = start(&project(&other), "task");
    let intended = task.root.clone();
    for wrong in [foreign.root, original.clone(), intended.join("src")] {
        task.root = wrong;
        assert!(validate(&task).is_err());
    }
    task.root = intended;
    git(&task.root, &["switch", "-c", "unrelated"]);
    assert!(validate(&task).is_err());
    git(&task.root, &["switch", "task"]);
    let start = task.tree.start.clone();
    task.tree.start = "--help".into();
    assert!(validate(&task).is_err());
    task.tree.start = start;
    let moved = task.root.with_file_name("moved");
    fs::rename(&task.root, &moved).expect("move");
    assert!(validate(&task).is_err());
    task.root = moved;
    assert!(validate(&task).is_err());
}

#[test]
fn merge_fast_forwards_only_after_both_checkouts_are_clean() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    fs::write(task.root.join("src/file"), "pending").expect("edit");
    assert!(merge(&task, &git(&task.root, &["rev-parse", "HEAD"])).is_err());
    commit(&task.root, "src/file", "finished");
    assert!(merge(&task, &task.tree.start).is_err());
    assert_eq!(git(&original, &["rev-parse", "HEAD"]), task.tree.start);
    fs::write(original.join("local"), "keep").expect("edit");
    assert!(merge(&task, &git(&task.root, &["rev-parse", "HEAD"])).is_err());
    assert_eq!(git(&original, &["rev-parse", "HEAD"]), task.tree.start);
    assert_eq!(
        fs::read_to_string(original.join("local")).expect("read"),
        "keep"
    );
    fs::remove_file(original.join("local")).expect("clean");
    merge(&task, &git(&task.root, &["rev-parse", "HEAD"])).expect("merge");
    assert_eq!(
        git(&original, &["rev-parse", "HEAD"]),
        git(&task.root, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        fs::read_to_string(original.join("src/file")).expect("read"),
        "finished"
    );
}

#[test]
fn concurrent_compatible_merges_keep_both_commits() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let one = start(&original, "one");
    let two = start(&original, "two");
    commit(&one.root, "first", "one");
    commit(&two.root, "second", "two");
    thread::scope(|s| {
        let other = s.spawn(|| merge(&one, &git(&one.root, &["rev-parse", "HEAD"])));
        merge(&two, &git(&two.root, &["rev-parse", "HEAD"])).expect("second merge");
        other.join().expect("thread").expect("first merge");
    });
    assert_eq!(git(&original, &["show", "HEAD:first"]), "one");
    assert_eq!(git(&original, &["show", "HEAD:second"]), "two");
    assert!(crate::git::changes(&one).expect("status").merged);
    assert!(crate::git::changes(&two).expect("status").merged);
    assert!(git(&original, &["status", "--porcelain"]).is_empty());
}

#[test]
fn conflict_leaves_original_head_index_and_files_unchanged() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&task.root, "src/file", "thread");
    commit(&original, "src/file", "original");
    let head = git(&original, &["rev-parse", "HEAD"]);
    assert!(merge(&task, &git(&task.root, &["rev-parse", "HEAD"])).is_err());
    assert_eq!(git(&original, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        fs::read_to_string(original.join("src/file")).expect("read"),
        "original"
    );
    assert!(git(&original, &["status", "--porcelain"]).is_empty());
    assert!(!original.join(".git/MERGE_HEAD").exists());
}

#[test]
fn divergent_merge_cannot_replace_ignored_local_files() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&original, ".gitignore", "local");
    fs::write(original.join("local"), "private").expect("ignored file");
    commit(&task.root, "local", "versioned");
    assert!(merge(&task, &git(&task.root, &["rev-parse", "HEAD"])).is_err());
    assert_eq!(
        fs::read_to_string(original.join("local")).expect("read"),
        "private"
    );
    assert!(git(&original, &["status", "--porcelain"]).is_empty());
    assert!(!original.join(".git/MERGE_HEAD").exists());
}
