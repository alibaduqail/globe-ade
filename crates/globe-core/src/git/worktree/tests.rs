use super::{Start, Stop, Target, Unusable, Worktree, comparison_pin, discover, recreate, text};
use crate::git::{Merged, Workspace, changes, has_commit};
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

fn create(project: &Path, root: &Path, name: &str, base: Option<&str>) -> Result<Worktree, String> {
    super::create(project, root, name, base, &Stop::default())
}

fn validate(target: &Target) -> Result<PathBuf, Unusable> {
    super::validate(target).map(|place| place.cwd)
}

/// Merges what Changes shows now.
fn merge(target: &Target) -> Result<Option<Merged>, String> {
    super::merge(target, &changes(target)?, None, &Stop::default())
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
    assert!(!has_commit(dir));

    let other = tempdir().expect("temp");
    let original = project(&other);
    git(&original, &["switch", "--detach"]);
    assert!(has_commit(&original));
    git(&original, &["switch", "main"]);
    assert!(has_commit(&original));
    git(&original, &["pack-refs", "--all"]);
    assert!(has_commit(&original));
    git(&original, &["switch", "--detach"]);
    let repo = discover(&original).expect("discovery").expect("Git");
    assert_eq!(repo.branch, None);
    assert_eq!(repo.branches, ["main"]);
    let detached = start(&original, "task");
    assert_eq!(detached.tree.base, None);
    assert_eq!(detached.tree.start, repo.head);
    assert!(merge(&detached).is_err());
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
fn comparison_copies_keep_the_reviewed_commit_and_subfolder_when_the_branch_moves() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let folder = original.join("src");
    let pin = comparison_pin(&folder).expect("pin");
    let copy = |name: &str| {
        let root = original.with_file_name(name);
        let tree = super::create(&folder, &root, name, Start::Pinned(&pin), &Stop::default())
            .expect("copy");
        Target {
            project: folder.clone(),
            root,
            tree,
        }
    };
    let first = copy("one");
    commit(&original, "src/file", "newer");
    fs::write(folder.join("file"), "unsaved").expect("edit");
    let second = copy("two");
    assert_ne!(pin.commit, git(&original, &["rev-parse", "HEAD"]));
    for target in [&first, &second] {
        assert_eq!(target.tree.base.as_deref(), Some("main"));
        assert_eq!(target.tree.start, pin.commit);
        assert_eq!(git(&target.root, &["rev-parse", "HEAD"]), pin.commit);
        let cwd = pin
            .check(&Workspace::from(target))
            .expect("verified")
            .into_path();
        assert_eq!(cwd, target.root.join("src"));
        assert_eq!(
            fs::read_to_string(cwd.join("file")).expect("read"),
            "initial"
        );
    }
    assert_eq!(
        fs::read_to_string(folder.join("file")).expect("original"),
        "unsaved"
    );
    assert!(pin.check(&Workspace::Project(folder)).is_err());
    fs::write(first.root.join("changed"), "edited").expect("edit");
    assert!(pin.check(&Workspace::from(&first)).is_err());
    git(&second.root, &["merge", "--ff-only", "main"]);
    assert!(pin.check(&Workspace::from(&second)).is_err());
}

#[test]
fn comparison_refuses_a_replaced_repository_and_damaged_commit_before_creating_a_copy() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let pin = comparison_pin(&original).expect("pin");
    let root = original.with_file_name("copy");
    let attempt = |pin: &super::Pin| {
        super::create(
            &original,
            &root,
            "attempt",
            Start::Pinned(pin),
            &Stop::default(),
        )
    };
    for commit in [
        "HEAD".to_owned(),
        git(&original, &["rev-parse", "HEAD^{tree}"]),
    ] {
        assert!(
            attempt(&super::Pin {
                commit,
                ..pin.clone()
            })
            .is_err()
        );
    }
    git(&original, &["switch", "--detach"]);
    assert!(comparison_pin(&original).is_err());
    git(&original, &["switch", "main"]);
    // A second checkout at the same path can even have the same commit.
    let moved = original.with_file_name("moved");
    fs::rename(&original, &moved).expect("move");
    git(
        &moved,
        &["clone", "--local", ".", original.to_str().expect("path")],
    );
    assert_eq!(git(&original, &["rev-parse", "HEAD"]), pin.commit);
    assert!(attempt(&pin).is_err());
    assert!(!root.exists());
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
    assert!(merge(&target).is_err());
    target.tree.subdir = "../original project/src".into();
    assert!(validate(&target).is_err());
    target.tree.subdir = "src".into();
    fs::rename(&cwd, target.root.join("moved")).expect("move");
    // The branch may have moved the folder, which leaves the whole checkout.
    assert_eq!(validate(&target).expect("cwd"), target.root);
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
    let copy = intended.with_file_name("copy");
    fs::create_dir(&copy).expect("a copy of the folder");
    fs::copy(intended.join(".git"), copy.join(".git")).expect("copy the link to the repository");
    let link = intended.with_file_name("link");
    symlink(&intended, &link).expect("symlink");
    for wrong in [
        foreign.root,
        original.clone(),
        intended.join("src"),
        copy,
        link,
    ] {
        task.root = wrong;
        let refused = validate(&task).expect_err("the wrong folder");
        assert!(matches!(refused, Unusable::Other(_)), "{refused}");
    }
    task.root = intended;
    let start = task.tree.start.clone();
    task.tree.start = "--help".into();
    assert!(validate(&task).is_err());
    task.tree.start = start;
    let moved = task.root.with_file_name("moved");
    fs::rename(&task.root, &moved).expect("move");
    assert!(matches!(validate(&task), Err(Unusable::Gone(_))));
    task.root = moved;
    assert!(validate(&task).is_err());
}

#[test]
fn merge_fast_forwards_only_after_both_checkouts_are_clean() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    fs::write(task.root.join("src/file"), "pending").expect("edit");
    assert!(merge(&task).is_err());
    let reviewed = changes(&task).expect("review");
    commit(&task.root, "src/file", "finished");
    assert!(super::merge(&task, &reviewed, None, &Stop::default()).is_err());
    assert_eq!(git(&original, &["rev-parse", "HEAD"]), task.tree.start);
    for staged in [false, true] {
        fs::write(original.join("src/file"), "keep").expect("edit");
        if staged {
            git(&original, &["add", "src/file"]);
        }
        let why = merge(&task).expect_err("an edit");
        assert!(why.contains("aren’t committed: src/file"), "{why}");
        assert_eq!(git(&original, &["rev-parse", "HEAD"]), task.tree.start);
        assert_eq!(
            fs::read_to_string(original.join("src/file")).expect("read"),
            "keep"
        );
    }
    git(
        &original,
        &["restore", "--staged", "--worktree", "src/file"],
    );
    merge(&task).expect("merge");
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
        let other = s.spawn(|| merge(&one));
        merge(&two).expect("second merge");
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
    assert_eq!(
        merge(&task).expect_err("conflict"),
        "main and this thread conflict in src/file. Ask the agent to merge main into this thread \
         and resolve that, then merge again."
    );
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
    assert!(merge(&task).is_err());
    assert_eq!(
        fs::read_to_string(original.join("local")).expect("read"),
        "private"
    );
    assert!(git(&original, &["status", "--porcelain"]).is_empty());
    assert!(!original.join(".git/MERGE_HEAD").exists());
}

/// Everything a failed merge could change: the commit, the index, what Git says
/// about each file, and a merge left half done.
fn state(root: &Path) -> [String; 4] {
    [
        git(root, &["rev-parse", "HEAD"]),
        git(root, &["ls-files", "--stage"]),
        git(root, &["status", "--porcelain", "--ignored", "-uall"]),
        root.join(".git/MERGE_HEAD").exists().to_string(),
    ]
}

#[test]
fn a_merge_keeps_the_files_that_git_does_not_know() {
    for diverged in [false, true] {
        let temp = tempdir().expect("temp");
        let original = project(&temp);
        fs::write(original.join(".git/info/exclude"), "*.env\n").expect("ignore");
        let task = start(&original, "task");
        commit(&task.root, "src/file", "finished");
        commit(&task.root, "new", "theirs");
        if diverged {
            commit(&original, "other", "meanwhile");
        }
        let mine = ["list.txt", "src/notes", "secret.env"];
        for file in mine {
            fs::write(original.join(file), "mine").expect("own file");
        }
        merge(&task).expect("merge");
        let read = |file: &str| fs::read_to_string(original.join(file)).expect(file);
        assert_eq!([read("src/file"), read("new")], ["finished", "theirs"]);
        assert_eq!(mine.map(read), ["mine"; 3]);
    }
}

#[test]
fn a_merge_never_overwrites_a_file_that_git_does_not_know() {
    // What the user has, and what the thread adds.
    let clashes = [
        ("new", "new"),
        ("folder/new", "folder/new"),
        ("folder", "folder/new"),
        ("folder/deep/own", "folder"),
    ];
    for diverged in [false, true] {
        for ignored in [false, true] {
            for (mine, theirs) in clashes {
                let case = format!("{mine} {theirs} {diverged} {ignored}");
                let temp = tempdir().expect("temp");
                let original = project(&temp);
                let task = start(&original, "task");
                let below = |root: &Path, file: &str| {
                    fs::create_dir_all(root.join(file).parent().expect("folder")).expect(file)
                };
                below(&task.root, theirs);
                commit(&task.root, theirs, "theirs");
                commit(&task.root, "src/file", "finished");
                if diverged {
                    commit(&original, "other", "meanwhile");
                }
                if ignored {
                    let rule = original.join(".git/info/exclude");
                    fs::write(rule, "new\nfolder\n").expect("ignore");
                }
                below(&original, mine);
                fs::write(original.join(mine), "mine").expect("own file");
                let before = state(&original);
                let why = merge(&task).expect_err(&case);
                let place = if theirs.starts_with(mine) {
                    mine
                } else {
                    theirs
                };
                assert!(
                    why.contains(&format!("its own: {place}. ")),
                    "{case}: {why}"
                );
                assert_eq!(state(&original), before, "{case}");
                let read = |file: &str| fs::read_to_string(original.join(file)).expect(file);
                assert_eq!(
                    (read(mine), read("src/file")),
                    ("mine".into(), "initial".into())
                );
                // Out of the way, it goes.
                fs::rename(original.join(mine), original.join("moved")).expect("move away");
                if mine == "folder/deep/own" {
                    fs::remove_dir_all(original.join("folder")).expect("empty folders");
                }
                merge(&task).expect(&case);
                assert_eq!(
                    (read(theirs), read("moved")),
                    ("theirs".into(), "mine".into())
                );
            }
        }
    }
}

/// Only what Git doesn't know is in the way of a new file. The merge itself takes
/// the rest away.
#[test]
fn a_merge_can_put_a_file_where_a_folder_was_and_change_the_case_of_a_name() {
    for diverged in [false, true] {
        let temp = tempdir().expect("temp");
        let original = project(&temp);
        fs::create_dir(original.join("pages")).expect("folder");
        commit(&original, "pages/one", "one");
        commit(&original, "readme.md", "read");
        commit(&original, "plain", "file");
        let task = start(&original, "task");
        git(&task.root, &["rm", "-r", "--quiet", "pages", "plain"]);
        git(&task.root, &["mv", "readme.md", "README.md"]);
        commit(&task.root, "pages", "a file now");
        fs::create_dir(task.root.join("plain")).expect("folder");
        commit(&task.root, "plain/one", "a folder now");
        if diverged {
            commit(&original, "other", "meanwhile");
        }
        merge(&task).expect("merge");
        let read = |file: &str| fs::read_to_string(original.join(file)).expect(file);
        assert_eq!(
            [read("pages"), read("plain/one")],
            ["a file now", "a folder now"]
        );
        assert_eq!(git(&original, &["ls-files", "README.md"]), "README.md");
        assert_eq!(git(&original, &["status", "--porcelain"]), "");
    }
}

/// The branch a thread's folder is on, as every launch sees it.
fn branch_at_launch(target: &Target) -> Option<String> {
    let checked = Workspace::Worktree(target.clone()).check();
    checked.expect("usable").branch().map(str::to_owned)
}

#[test]
fn whatever_an_agent_does_to_its_branch_the_folder_stays_usable() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    assert_eq!(branch_at_launch(&task).as_deref(), Some("task"));
    git(&task.root, &["switch", "-c", "feature/x"]);
    assert_eq!(branch_at_launch(&task).as_deref(), Some("feature/x"));
    git(&task.root, &["branch", "-m", "renamed"]);
    assert_eq!(branch_at_launch(&task).as_deref(), Some("renamed"));
    // The first commit of the thread rewrites the one it started from.
    git(&task.root, &["commit", "--amend", "-m", "amended"]);
    assert_eq!(branch_at_launch(&task).as_deref(), Some("renamed"));
    commit(&task.root, "src/file", "thread");
    commit(&original, "src/file", "original");
    let args = ["rebase", "main"].map(OsStr::new);
    assert!(super::git(&task.root, &args).is_err());
    assert_eq!(branch_at_launch(&task), None);
    assert_eq!(changes(&task).expect("changes").branch, None);
    assert!(
        merge(&task)
            .expect_err("rebasing")
            .contains("isn’t on a branch")
    );
    git(&task.root, &["rebase", "--abort"]);
    git(&task.root, &["switch", "--orphan", "empty"]);
    assert_eq!(branch_at_launch(&task).as_deref(), Some("empty"));
    assert_eq!(changes(&task).expect("changes").commits, 0);
}

#[test]
fn a_merge_takes_the_branch_the_thread_is_on_now() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    git(&task.root, &["switch", "-c", "feature/x"]);
    commit(&task.root, "first", "one");
    let reviewed = changes(&task).expect("review");
    assert_eq!(reviewed.branch.as_deref(), Some("feature/x"));
    // The same commit under another name is not what the user confirmed.
    git(&task.root, &["switch", "-c", "other"]);
    assert!(super::merge(&task, &reviewed, None, &Stop::default()).is_err());
    git(&task.root, &["switch", "feature/x"]);
    commit(&original, "second", "two");
    super::merge(&task, &reviewed, None, &Stop::default()).expect("merge");
    assert_eq!(
        git(&original, &["log", "-1", "--format=%s"]),
        "Merge branch 'feature/x'"
    );
}

#[test]
fn a_base_that_dropped_the_start_blocks_a_merge_only_until_a_rebase() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    commit(&original, "dropped", "dropped");
    let task = start(&original, "task");
    commit(&task.root, "first", "one");
    git(&original, &["reset", "--hard", "HEAD~1"]);
    // Nobody asked this thread to bring the commit back, or shows it as its own.
    let shown = changes(&task).expect("changes");
    assert_eq!((shown.commits, shown.files.len()), (1, 1));
    assert!(
        merge(&task)
            .expect_err("dropped")
            .contains("rebase this thread")
    );
    git(&task.root, &["rebase", "--onto", "main", "HEAD~1"]);
    merge(&task).expect("merge");
    assert!(!original.join("dropped").exists());
}

#[test]
fn a_hook_that_refuses_a_merge_leaves_the_project_as_it_was() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&task.root, "first", "one");
    commit(&original, "second", "two");
    let hooks = temp.path().join("hooks");
    fs::create_dir(&hooks).expect("hooks");
    globe_testing::script(
        &hooks.join("pre-merge-commit"),
        "#!/bin/sh\necho 'Tests failed'\nexit 1\n",
    );
    git(
        &original,
        &["config", "core.hooksPath", hooks.to_str().expect("path")],
    );
    fs::write(original.join("own"), "mine").expect("own file");
    let before = state(&original);
    let why = merge(&task).expect_err("refused");
    assert!(
        why.contains("Tests failed") && why.ends_with("Nothing was merged."),
        "{why}"
    );
    assert_eq!(state(&original), before);
    let own = fs::read_to_string(original.join("own")).expect("own file");
    assert_eq!(own, "mine");
}

#[test]
fn comparison_recovery_never_adopts_another_commit_or_overwrites_a_moved_branch() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let pin = comparison_pin(&original).expect("pin");
    let task = start(&original, "attempt");
    git(
        &original,
        &["worktree", "remove", task.root.to_str().expect("path")],
    );
    commit(&original, "src/file", "newer");
    git(&original, &["branch", "-f", "attempt", "main"]);
    let restore = Some(super::Restore::Pinned(&pin));
    assert!(recreate(&task, restore, &Stop::default()).is_err());
    assert!(!task.root.exists());
    assert_eq!(
        git(&original, &["rev-parse", "attempt"]),
        git(&original, &["rev-parse", "main"])
    );
    git(&original, &["branch", "-d", "attempt"]);
    let again = recreate(&task, restore, &Stop::default()).expect("pinned copy");
    assert_eq!(again.tree, task.tree);
    pin.check(&Workspace::from(&task)).expect("same commit");
    assert_eq!(
        fs::read_to_string(task.root.join("src/file")).expect("file"),
        "initial"
    );
}

#[test]
fn a_deleted_folder_comes_back_on_its_branch() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&task.root, "first", "one");
    fs::remove_dir_all(&task.root).expect("delete");
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(
        why.contains("Its branch task is still in the project"),
        "{why}"
    );
    // Somebody may have the branch open elsewhere by now.
    git(&original, &["worktree", "prune"]);
    git(&original, &["switch", "task"]);
    let busy = recreate(&task, None, &Stop::default()).expect_err("open elsewhere");
    assert!(
        busy.starts_with("task is open in another folder, /"),
        "{busy}"
    );
    git(&original, &["switch", "main"]);
    recreate(&task, None, &Stop::default()).expect("recreate");
    assert_eq!(
        fs::read_to_string(task.root.join("first")).expect("read"),
        "one"
    );
    // A folder that is there is never replaced.
    fs::write(task.root.join("first"), "newer").expect("edit");
    assert!(recreate(&task, None, &Stop::default()).is_err());
    assert_eq!(
        fs::read_to_string(task.root.join("first")).expect("read"),
        "newer"
    );

    fs::remove_dir_all(&task.root).expect("delete");
    git(&original, &["worktree", "prune"]);
    git(&original, &["branch", "-D", "task"]);
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(why.contains("no branch task any more"), "{why}");
    recreate(&task, None, &Stop::default()).expect("recreate");
    assert_eq!(branch_at_launch(&task).as_deref(), Some("task"));
    assert_eq!(git(&task.root, &["rev-parse", "HEAD"]), task.tree.start);
}

/// People tidy up once a thread is merged. The next prompt must not begin with
/// the project as it was before that.
#[test]
fn a_merged_thread_that_was_tidied_up_goes_on_from_its_base() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let mut task = start(&original, "task");
    commit(&task.root, "first", "one");
    merge(&task).expect("merge");
    commit(&original, "later", "two");
    git(
        &original,
        &["worktree", "remove", task.root.to_str().expect("path")],
    );
    git(&original, &["branch", "-d", "task"]);
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(why.contains("from main as it is now"), "{why}");
    task.tree = recreate(&task, None, &Stop::default())
        .expect("recreate")
        .tree;
    let newest = git(&original, &["rev-parse", "main"]);
    assert_eq!(git(&task.root, &["rev-parse", "HEAD"]), newest);
    assert_eq!(task.tree.start, newest);
    assert!(task.root.join("first").exists() && task.root.join("later").exists());

    // A base that was rewritten lacks what the thread began with.
    fs::remove_dir_all(&task.root).expect("delete");
    git(&original, &["worktree", "prune"]);
    git(&original, &["branch", "-D", "task"]);
    git(&original, &["reset", "-q", "--hard", "HEAD~1"]);
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(why.contains("the commit the thread started at"), "{why}");
    recreate(&task, None, &Stop::default()).expect("recreate");
    assert_eq!(git(&task.root, &["rev-parse", "HEAD"]), newest);
}

/// The user can rename the branch in a terminal, and Globe hears of it only when
/// it looks at the folder again.
#[test]
fn a_deleted_folder_comes_back_on_the_branch_it_had_last() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let mut task = start(&original, "task");
    commit(&task.root, "first", "one");
    git(&task.root, &["branch", "-m", "tidy/name"]);
    fs::remove_dir_all(&task.root).expect("delete");
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(why.contains("Its branch tidy/name is still"), "{why}");
    task.tree = recreate(&task, None, &Stop::default())
        .expect("recreate")
        .tree;
    assert_eq!(task.tree.branch, "tidy/name");
    assert_eq!(branch_at_launch(&task).as_deref(), Some("tidy/name"));
    assert_eq!(
        fs::read_to_string(task.root.join("first")).expect("read"),
        "one"
    );
    assert_eq!(git(&original, &["branch", "--list", "task"]), "");
}

#[test]
fn a_folder_that_was_only_moved_can_go_back_with_all_it_had() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    fs::write(task.root.join("src/file"), "staged").expect("edit");
    git(&task.root, &["add", "src/file"]);
    let moved = original.with_file_name("moved");
    fs::rename(&task.root, &moved).expect("move");
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    let place = task.root.display().to_string();
    assert!(
        why.contains("If you moved the folder") && why.contains(&place),
        "{why}"
    );
    fs::rename(&moved, &task.root).expect("move back");
    validate(&task).expect("usable again");
    assert_eq!(git(&task.root, &["show", ":src/file"]), "staged");
}

#[test]
fn a_project_with_a_branch_called_globe_can_have_threads() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    git(&original, &["branch", "globe"]);
    assert_eq!(start(&original, "globe/one").tree.branch, "globe-one");
    let root = original.with_file_name("two");
    let clash = create(&original, &root, "main/two", None).expect_err("clash");
    assert!(clash.contains("Choose another name"), "{clash}");
}

/// A project whose checkouts stop at one file until `release` is there. Returns
/// the file that says one got that far.
fn slow_checkout(original: &Path) -> PathBuf {
    let started = original.with_file_name("started");
    let release = original.with_file_name("release");
    fs::write(original.join(".gitattributes"), "slow filter=slow\n").expect("attributes");
    git(original, &["add", "."]);
    commit(original, "slow", "slow");
    let smudge = format!(
        "touch '{}'; {}; cat",
        started.display(),
        globe_testing::until(&format!("'{}'", release.display()))
    );
    git(original, &["config", "filter.slow.smudge", &smudge]);
    git(original, &["config", "filter.slow.clean", "cat"]);
    git(original, &["config", "filter.slow.required", "true"]);
    started
}

fn wait_for(path: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "no {}",
            path.display()
        );
        thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn waiting_for_another_checkout_can_be_stopped_without_starting_a_branch() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    // This other checkout shares the worktree registry, but its commit has
    // no slow filter. Left to itself the second copy would finish first.
    let other = start(&original, "other");
    let pin = comparison_pin(&other.root).expect("pin");
    let started = slow_checkout(&original);
    let root = original.with_file_name("second");
    let stop = Stop::default();
    let copy = |stop: &Stop| super::create(&other.root, &root, "second", Start::Pinned(&pin), stop);
    let (done, result) = std::sync::mpsc::channel();
    thread::scope(|scope| {
        let first = scope.spawn(|| start(&original, "first"));
        wait_for(&started);
        let second = scope.spawn(|| done.send(copy(&stop)).unwrap());
        let early = result.recv_timeout(std::time::Duration::from_millis(500));
        stop.now();
        let outcome = early.or_else(|_| result.recv_timeout(std::time::Duration::from_secs(5)));
        fs::write(original.with_file_name("release"), "").expect("release");
        first.join().expect("first checkout");
        second.join().expect("second checkout");
        assert_eq!(outcome.expect("checkout stopped"), Err("Stopped.".into()));
    });
    assert!(!root.exists());
    assert!(git(&original, &["branch", "--list", "second"]).is_empty());
    let retry = copy(&Stop::default()).expect("retry");
    assert_eq!(retry.start, pin.commit);
}

#[test]
fn a_stopped_checkout_leaves_nothing_behind() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let started = slow_checkout(&original);
    let root = original.with_file_name("threads").join("task");
    let stop = Stop::default();
    let made = thread::scope(|s| {
        let making = s.spawn(|| super::create(&original, &root, "task", None, &stop));
        wait_for(&started);
        stop.now();
        making.join().expect("thread")
    });
    assert_eq!(made, Err("Stopped.".into()));
    assert!(!root.exists());
    assert_eq!(
        git(&original, &["branch", "--format=%(refname:short)"]),
        "main"
    );
    fs::write(original.with_file_name("release"), "").expect("release");
    start(&original, "task");
}

#[test]
fn a_checkout_that_was_killed_is_cleared_for_the_next_try() {
    use std::os::unix::process::CommandExt;
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let started = slow_checkout(&original);
    let root = original.with_file_name("task");
    let mut killed = std::process::Command::new("/usr/bin/git")
        .current_dir(&original)
        .args(["worktree", "add", "-b", "globe/old", "--"])
        .args([root.as_os_str(), OsStr::new("main")])
        .process_group(0)
        .spawn()
        .expect("git");
    wait_for(&started);
    crate::process::stop_group(&mut killed).expect("kill");
    fs::write(original.with_file_name("release"), "").expect("release");
    assert!(root.read_dir().expect("half a checkout").next().is_some());
    let tree = create(&original, &root, "globe/new", None).expect("second try");
    assert_eq!(
        git(&original, &["branch", "--format=%(refname:short)"]),
        "globe/new\nmain"
    );

    // One that finished before anyone noted it goes too, until it holds work.
    create(&original, &root, "globe/newer", None).expect("third try");
    fs::write(root.join("src/file"), "work").expect("edit");
    assert!(create(&original, &root, "globe/newest", None).is_err());
    assert_eq!(
        fs::read_to_string(root.join("src/file")).expect("read"),
        "work"
    );
    git(&root, &["commit", "-am", "work"]);
    assert!(create(&original, &root, "globe/newest", None).is_err());
    assert_eq!(tree.base.as_deref(), Some("main"));
}
