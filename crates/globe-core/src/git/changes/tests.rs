use crate::git::{
    Area, Change, Target, changes, command::text, commit, create, diff, discard, push, stage,
    unstage,
};
use std::{ffi::OsStr, fs, os::unix::fs::symlink, path::Path};
use tempfile::{TempDir, tempdir};

fn git(dir: &Path, args: &[&str]) -> String {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    text(dir, &args).expect("scratch Git command")
}

fn fixture() -> (TempDir, Target) {
    let dir = tempdir().expect("scratch folder");
    let source = dir.path().join("source");
    let project = source.join("project");
    let root = dir.path().join("thread");
    fs::create_dir_all(&project).expect("project folder");
    git(&source, &["init", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Globe"),
        ("user.email", "tests@example.invalid"),
        ("commit.gpgSign", "false"),
        ("tag.gpgSign", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(&source, &["config", key, value]);
    }
    fs::write(source.join("shared"), "start\n").expect("tracked file");
    fs::write(project.join("code"), "original\n").expect("project file");
    git(&source, &["add", "."]);
    git(&source, &["commit", "-m", "start"]);
    let tree = create(&project, &root, "globe/task", None).expect("linked worktree");
    (
        dir,
        Target {
            project,
            root,
            tree,
        },
    )
}

fn file(area: Area, kind: char, path: &str) -> Change {
    Change {
        area,
        kind,
        path: path.into(),
    }
}

#[test]
fn partial_staging_and_discard_keep_the_index_and_original_checkout_intact() {
    let (_dir, target) = fixture();
    let path = target.root.join("shared");
    let working = file(Area::Working, 'M', "shared");
    let staged = file(Area::Staged, 'M', "shared");
    fs::write(&path, "index\n").expect("edit");
    stage(&target, &working).expect("stage");
    fs::write(&path, "working\n").expect("edit again");
    assert_eq!(
        changes(&target).expect("status").files,
        [working.clone(), staged.clone()]
    );
    let patch = diff(&target, &working).expect("working patch");
    assert!(patch.contains("-index\n+working\n"));
    let cached = diff(&target, &staged).expect("staged patch");
    assert!(cached.contains("-start\n+index\n"));
    assert!(discard(&target, &staged, &cached).is_err());
    fs::write(&path, "newer\n").expect("concurrent edit");
    assert!(discard(&target, &working, &patch).is_err());
    assert_eq!(fs::read_to_string(&path).expect("kept edit"), "newer\n");
    let latest = diff(&target, &working).expect("fresh patch");
    discard(&target, &working, &latest).expect("restore from index");
    assert_eq!(fs::read_to_string(&path).expect("restored"), "index\n");
    fs::write(&path, "unstaged\n").expect("edit before commit");
    assert!(commit(&target, "  ").is_err());
    commit(&target, "Commit staged work").expect("commit");
    let committed = file(Area::Committed, 'M', "shared");
    let status = changes(&target).expect("committed status");
    assert_eq!(status.commits, 1);
    assert_eq!(status.files, [working, committed.clone()]);
    assert_eq!(diff(&target, &committed).expect("committed patch"), cached);
    assert_eq!(git(&target.project, &["show", "HEAD:shared"]), "start");
    assert_eq!(git(&target.project, &["status", "--porcelain"]), "");
}

#[test]
fn untracked_paths_and_pathspecs_are_literal_and_unstage_keeps_the_file() {
    let (_dir, target) = fixture();
    for name in ["-", "-x *\t[ab]\n", ":(glob)*"] {
        fs::write(target.root.join(name), "new\n").expect("untracked file");
    }
    for name in ["-", "-x *\t[ab]\n", ":(glob)*"] {
        let change = file(Area::Working, '?', name);
        let patch = diff(&target, &change).expect("untracked patch");
        assert!(patch.contains("+new\n"));
        assert!(discard(&target, &change, &patch).is_err());
        stage(&target, &change).expect("add just this file");
        let staged = file(Area::Staged, 'A', name);
        let status = changes(&target).expect("status");
        assert_eq!(status.files.len(), 3);
        assert_eq!(status.files[2], staged);
        assert_eq!(status.files[1].area, Area::Working);
        unstage(&target, &staged).expect("unstage");
        assert_eq!(
            fs::read_to_string(target.root.join(name)).expect("kept"),
            "new\n"
        );
    }
}

#[test]
fn restore_deleted_files_without_replacing_directories_or_following_links() {
    let (dir, target) = fixture();
    let path = target.root.join("shared");
    let deleted = file(Area::Working, 'D', "shared");
    fs::remove_file(&path).expect("simulate deletion");
    let patch = diff(&target, &deleted).expect("deleted");
    discard(&target, &deleted, &patch).expect("restore");
    assert_eq!(fs::read_to_string(&path).expect("restored file"), "start\n");
    fs::remove_file(&path).expect("second deletion");
    fs::create_dir(&path).expect("replace with directory");
    fs::write(path.join("keep"), "untracked").expect("nested file");
    assert!(discard(&target, &deleted, &patch).is_err());
    assert!(stage(&target, &deleted).is_err());
    assert_eq!(
        fs::read_to_string(path.join("keep")).expect("kept"),
        "untracked"
    );
    let outside = dir.path().join("outside");
    fs::write(&outside, "private").expect("outside file");
    symlink(&outside, target.root.join("link")).expect("symlink");
    for name in ["link", "../outside", ".git", "shared"] {
        let change = file(Area::Working, '?', name);
        assert!(diff(&target, &change).is_err());
        assert!(stage(&target, &change).is_err());
    }
    assert_eq!(
        fs::read_to_string(outside).expect("outside intact"),
        "private"
    );
}

#[test]
fn unstaging_a_deleted_file_cannot_drop_a_nested_staged_file() {
    let (_dir, target) = fixture();
    let path = target.root.join("shared");
    fs::remove_file(&path).expect("delete file");
    fs::create_dir(&path).expect("replace with directory");
    fs::write(path.join("child"), "only copy").expect("nested file");
    git(&target.root, &["add", "--", "shared"]);
    fs::remove_file(path.join("child")).expect("remove working copy");
    fs::remove_dir(&path).expect("remove directory");
    let deleted = file(Area::Staged, 'D', "shared");
    assert!(unstage(&target, &deleted).is_err());
    assert_eq!(git(&target.root, &["show", ":shared/child"]), "only copy");
}

#[test]
fn preview_skips_diff_drivers_and_refuses_binary_or_incomplete_text() {
    let (_dir, target) = fixture();
    let root = &target.root;
    git(root, &["config", "diff.test.command", "false"]);
    git(root, &["config", "diff.test.textconv", "false"]);
    fs::write(root.join(".gitattributes"), "shared diff=test\n").expect("diff driver");
    let path = root.join("shared");
    let change = file(Area::Working, 'M', "shared");
    fs::write(&path, "text\n").expect("text");
    let patch = diff(&target, &change).expect("built-in diff");
    assert!(patch.contains("+text\n"));
    for data in [
        b"bin\0ary".to_vec(),
        vec![0xff],
        vec![b'a'; 300_000],
        vec![b'\n'; 5000],
    ] {
        fs::write(&path, &data).expect("edit");
        assert!(diff(&target, &change).is_err());
        assert!(discard(&target, &change, &patch).is_err());
        assert_eq!(fs::read(&path).expect("file preserved"), data);
    }
}

#[test]
fn push_only_the_thread_branch_and_reject_non_fast_forward_updates() {
    let (dir, target) = fixture();
    let root = &target.root;
    assert!(!changes(&target).expect("status").has_origin);
    assert!(push(&target, &git(root, &["rev-parse", "HEAD"])).is_err());
    let remote = dir.path().join("origin.git");
    git(dir.path(), &["init", "--bare", "origin.git"]);
    git(
        root,
        &["remote", "add", "origin", remote.to_str().expect("path")],
    );
    git(root, &["config", "push.followTags", "true"]);
    git(
        root,
        &[
            "config",
            "remote.origin.push",
            "refs/heads/main:refs/heads/main",
        ],
    );
    git(root, &["tag", "-a", "local", "-m", "local"]);
    assert!(changes(&target).expect("status").has_origin);
    fs::write(root.join("shared"), "published\n").expect("edit");
    stage(&target, &file(Area::Working, 'M', "shared")).expect("stage");
    commit(&target, "first").expect("commit");
    assert!(push(&target, &target.tree.start).is_err());
    assert_eq!(git(&remote, &["for-each-ref"]), "");
    push(&target, &git(root, &["rev-parse", "HEAD"])).expect("push to local bare repo");
    assert_eq!(
        git(&remote, &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/globe/task"
    );
    git(root, &["commit", "--amend", "-m", "divergent"]);
    assert!(push(&target, &git(root, &["rev-parse", "HEAD"])).is_err());
    assert_eq!(
        git(&remote, &["log", "-1", "--format=%s", "globe/task"]),
        "first"
    );
}

#[test]
fn background_work_from_a_commit_hook_outlives_the_commit() {
    use std::{
        os::unix::fs::PermissionsExt,
        thread::sleep,
        time::{Duration, Instant},
    };
    let (dir, target) = fixture();
    let hooks = dir.path().join("hooks");
    let done = dir.path().join("done");
    fs::create_dir(&hooks).expect("hooks folder");
    let hook = hooks.join("post-commit");
    let script = format!("#!/bin/sh\n(sleep 0.3; touch '{}') &\n", done.display());
    fs::write(&hook, script).expect("hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).expect("executable");
    let hooks = hooks.to_str().expect("path");
    git(&target.root, &["config", "core.hooksPath", hooks]);
    fs::write(target.root.join("shared"), "changed\n").expect("edit");
    stage(&target, &file(Area::Working, 'M', "shared")).expect("stage");
    commit(&target, "Run the hook").expect("commit");
    assert!(!done.exists());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done.exists() && Instant::now() < deadline {
        sleep(Duration::from_millis(20));
    }
    assert!(done.exists());
}
