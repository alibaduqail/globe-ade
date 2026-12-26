use super::{super::worktree::create, Kept, create_from};
use crate::git::{Stop, Target, changes, command::text};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};
use tempfile::tempdir;

fn git(dir: &Path, args: &[&str]) -> String {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    text(dir, &args).expect("git fixture command")
}

fn write(root: &Path, name: &str, contents: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("folder")).expect("folder");
    fs::write(path, contents).expect("write");
}

/// A project with one commit, and a thread in a copy of it.
fn thread(temp: &Path) -> Target {
    let project = temp.canonicalize().expect("temp folder").join("project");
    fs::create_dir(&project).expect("folder");
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["config", "user.name", "Mira"]);
    git(&project, &["config", "user.email", "mira@example.invalid"]);
    write(&project, "page", "one");
    write(&project, "old", "goes");
    write(&project, ".gitignore", "secret\n");
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-qm", "First"]);
    let root = temp.canonicalize().expect("temp folder").join("copy");
    let tree = create(&project, &root, "task", None, &Stop::default()).expect("copy");
    Target {
        project,
        root,
        tree,
    }
}

/// Globe's own folder for what it keeps of the threads.
fn stores(old: &Target) -> PathBuf {
    old.root.with_file_name("kept: \"stores\"")
}

fn keep(old: &Target) -> Result<Kept, String> {
    super::keep(old, &stores(old), "thread", &Stop::default())
}

fn go_back(old: &Target, kept: &Kept, name: &str) -> Result<Target, String> {
    let root = old.root.with_file_name(name);
    let tree = create_from(old, kept, &stores(old), &root, name, &Stop::default())?;
    Ok(Target {
        project: old.project.clone(),
        root,
        tree,
    })
}

fn read(root: &Path, name: &str) -> Option<String> {
    fs::read_to_string(root.join(name)).ok()
}

/// Every file in the project's repository, but for the logs of the branches.
fn repository(old: &Target) -> Vec<PathBuf> {
    let mut waiting = vec![old.project.join(".git")];
    let mut files = Vec::new();
    while let Some(folder) = waiting.pop() {
        for entry in fs::read_dir(folder).expect("folder").flatten() {
            match entry.path() {
                path if path.is_dir() => waiting.push(path),
                path => files.push(path),
            }
        }
    }
    files.sort();
    files
}

#[test]
fn a_copy_comes_back_as_it_was_and_the_old_one_stays_as_it_is() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    // One commit, one edit, one staged edit, a new file, a deleted one and one that
    // Git is told to leave alone.
    write(&old.root, "page", "two");
    git(&old.root, &["commit", "-qam", "Second"]);
    write(&old.root, "page", "three");
    write(&old.root, "staged", "yes");
    git(&old.root, &["add", "staged"]);
    write(&old.root, "new/file é", "new");
    write(&old.root, "secret", "key");
    fs::remove_file(old.root.join("old")).expect("delete");
    let before = git(&old.root, &["status", "--porcelain"]);
    let files = repository(&old);
    let kept = keep(&old).expect("keep");
    assert_eq!(git(&old.root, &["status", "--porcelain"]), before);
    assert_eq!(repository(&old), files, "something is in the repository");

    // The thread goes on, and commits over all of it. Git clears up.
    write(&old.root, "page", "four");
    fs::remove_dir_all(old.root.join("new")).expect("delete");
    git(&old.root, &["add", "-A"]);
    git(&old.root, &["commit", "-qm", "Third"]);
    let after = git(&old.root, &["rev-parse", "HEAD"]);
    git(&old.project, &["gc", "-q", "--prune=now"]);
    git(&old.root, &["fsck"]);

    let new = go_back(&old, &kept, "again").expect("go back");
    assert_eq!(read(&new.root, "page").as_deref(), Some("three"));
    assert_eq!(read(&new.root, "staged").as_deref(), Some("yes"));
    assert_eq!(read(&new.root, "new/file é").as_deref(), Some("new"));
    assert_eq!(read(&new.root, "old"), None);
    assert_eq!(read(&new.root, "secret"), None);
    assert_eq!(git(&new.root, &["log", "-1", "--format=%s"]), "Second");
    // It has the same base, so the work from before the prompt is its own too.
    assert_eq!(new.tree.start, old.tree.start);
    let files = changes(&new).expect("changes").files;
    let mut paths: Vec<PathBuf> = files.into_iter().map(|file| file.path).collect();
    paths.sort();
    paths.dedup();
    assert_eq!(
        paths,
        ["new/file é", "old", "page", "staged"].map(PathBuf::from)
    );
    // Nothing there needs what only Globe has.
    fs::remove_dir_all(stores(&old)).expect("delete");
    git(&new.root, &["add", "-A"]);
    git(&new.root, &["commit", "-qm", "Another way"]);
    git(&new.root, &["fsck"]);
    assert_eq!(git(&old.root, &["rev-parse", "HEAD"]), after);
    assert_eq!(read(&old.root, "page").as_deref(), Some("four"));
}

#[test]
fn a_clean_copy_comes_back_too_and_what_is_gone_is_said() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    let kept = keep(&old).expect("keep");
    assert_eq!(kept.files, None);
    let new = go_back(&old, &kept, "again").expect("go back");
    assert_eq!(git(&new.root, &["status", "--porcelain"]), "");

    write(&old.root, "page", "edited");
    let kept = keep(&old).expect("keep");
    fs::remove_dir_all(stores(&old)).expect("delete");
    let why = go_back(&old, &kept, "later").expect_err("gone");
    assert!(why.contains("no longer has the files"), "{why}");
    assert!(!old.root.with_file_name("later").exists());
}

/// Such as a filter of the user's that fails, or a full disk.
#[test]
fn a_copy_that_fails_leaves_no_folder_and_no_branch() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    write(&old.root, "page", "edited");
    write(&old.root, ".gitattributes", "page filter=broken\n");
    let kept = keep(&old).expect("keep");
    for (key, value) in [
        ("filter.broken.smudge", "false"),
        ("filter.broken.required", "true"),
    ] {
        git(&old.project, &["config", key, value]);
    }
    let branches = git(&old.project, &["for-each-ref"]);
    go_back(&old, &kept, "later").expect_err("the filter fails");
    assert!(!old.root.with_file_name("later").exists());
    assert_eq!(git(&old.project, &["for-each-ref"]), branches);
    assert!(!git(&old.project, &["worktree", "list"]).contains("later"));
    // The user takes the filter out, and nothing is in the way.
    git(&old.project, &["config", "filter.broken.required", "false"]);
    go_back(&old, &kept, "later").expect("go back");
}

/// On most Macs both names are the same file.
#[test]
fn a_file_whose_name_only_changed_its_capitals_is_not_lost() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    git(&old.root, &["mv", "page", "Page"]);
    let kept = keep(&old).expect("keep");
    let new = go_back(&old, &kept, "again").expect("go back");
    let names = fs::read_dir(&new.root).expect("folder").flatten();
    let names: Vec<_> = names.map(|file| file.file_name()).collect();
    assert!(names.contains(&"Page".into()), "{names:?}");
    assert!(!names.contains(&"page".into()), "{names:?}");
}

/// Git tells that a file changed by its time, and both are of the same moment here.
#[test]
fn an_edit_in_the_same_moment_as_a_commit_is_kept() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    for text in ["aaa", "bbb", "ccc"] {
        write(&old.root, "page", text);
        git(&old.root, &["commit", "-qam", text]);
        write(&old.root, "page", "zzz");
        let kept = keep(&old).expect("keep");
        assert!(kept.files.is_some(), "the edit after {text} is missing");
    }
}

#[test]
fn what_can_not_be_kept_says_why() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    let large = fs::File::create(old.root.join("large")).expect("file");
    large.set_len(super::MOST_BYTES + 1).expect("size");
    let why = keep(&old).expect_err("too large");
    assert!(why.contains("Too much"), "{why}");
    // One that Git is told to leave alone doesn't count.
    fs::rename(old.root.join("large"), old.root.join("secret")).expect("rename");
    keep(&old).expect("keep");
    // One that Git knows does.
    let page = fs::File::create(old.root.join("page")).expect("file");
    page.set_len(super::MOST_BYTES + 1).expect("size");
    keep(&old).expect_err("too large");
    write(&old.root, "page", "small");

    let stop = Stop::default();
    stop.now();
    let why = super::keep(&old, &stores(&old), "thread", &stop).expect_err("stopped");
    assert_eq!(why, "Stopped.");

    git(&old.root, &["init", "-q", "nested"]);
    write(&old.root, "nested/file", "x");
    git(&old.root.join("nested"), &["add", "-A"]);
    git(
        &old.root.join("nested"),
        &[
            "-c",
            "user.name=M",
            "-c",
            "user.email=m@x.invalid",
            "commit",
            "-qm",
            "x",
        ],
    );
    let nested = |old: &Target| {
        let why = keep(old).expect_err("a repository in the copy");
        assert!(why.contains("Another Git repository"), "{why}");
    };
    nested(&old);
    // Then Git knows it, but not what is in it.
    git(&old.root, &["add", "nested"]);
    nested(&old);
    git(&old.root, &["rm", "-rqf", "--cached", "nested"]);
    fs::remove_dir_all(old.root.join("nested")).expect("delete");
    keep(&old).expect("keep");

    git(&old.root, &["config", "core.sparseCheckout", "true"]);
    let why = keep(&old).expect_err("a part");
    assert!(why.contains("Only a part"), "{why}");
}

/// Git then wants to change the files of submodules too, in a folder that has none.
#[test]
fn a_project_with_submodules_can_go_back_while_they_are_left_alone() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    let library = old.root.with_file_name("library");
    git(
        &old.project,
        &["clone", "-q", ".", library.to_str().expect("path")],
    );
    let allow = ["-c", "protocol.file.allow=always"];
    let add = [
        "submodule",
        "add",
        "-q",
        library.to_str().expect("path"),
        "sub",
    ];
    git(&old.root, &[&allow[..], &add].concat());
    git(&old.root, &["commit", "-qm", "Library"]);
    git(&old.project, &["config", "submodule.recurse", "true"]);
    write(&old.root, "page", "edited");
    let kept = keep(&old).expect("keep");
    let new = go_back(&old, &kept, "again").expect("go back");
    assert_eq!(read(&new.root, "page").as_deref(), Some("edited"));
    write(&old.root, "sub/page", "edited in there");
    let why = keep(&old).expect_err("work in the submodule");
    assert!(why.contains("Another Git repository"), "{why}");
}
