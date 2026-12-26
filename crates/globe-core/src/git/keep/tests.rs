use super::{super::worktree::create, Kept, create_from, keep};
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

fn go_back(old: &Target, kept: &Kept, name: &str) -> Target {
    let root = old.root.with_file_name(name);
    let tree = create_from(old, kept, &root, name, &Stop::default()).expect("go back");
    Target {
        project: old.project.clone(),
        root,
        tree,
    }
}

fn read(root: &Path, name: &str) -> Option<String> {
    fs::read_to_string(root.join(name)).ok()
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
    let branches = git(&old.project, &["for-each-ref"]);
    let kept = keep(&old, "1").expect("keep");
    assert_eq!(git(&old.root, &["status", "--porcelain"]), before);
    assert_eq!(git(&old.project, &["for-each-ref"]), branches);
    let folder = old.project.join(".git/worktrees/copy");
    let left = fs::read_dir(folder).expect("folder").filter_map(Result::ok);
    let left: Vec<_> = left.map(|file| file.file_name()).collect();
    assert!(
        left.iter()
            .all(|name| !name.to_string_lossy().starts_with("globe-")),
        "{left:?}"
    );

    // The thread goes on, and commits over all of it.
    write(&old.root, "page", "four");
    fs::remove_dir_all(old.root.join("new")).expect("delete");
    git(&old.root, &["add", "-A"]);
    git(&old.root, &["commit", "-qm", "Third"]);
    let after = git(&old.root, &["rev-parse", "HEAD"]);

    let new = go_back(&old, &kept, "again");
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
    assert_eq!(git(&old.root, &["rev-parse", "HEAD"]), after);
    assert_eq!(read(&old.root, "page").as_deref(), Some("four"));
}

#[test]
fn a_clean_copy_needs_no_commit_and_what_git_forgot_is_said() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    let kept = keep(&old, "1").expect("keep");
    assert_eq!(kept.head, kept.files);
    let new = go_back(&old, &kept, "again");
    assert_eq!(git(&new.root, &["status", "--porcelain"]), "");

    // Nothing holds a snapshot once its copy is gone.
    write(&old.root, "page", "edited");
    let kept = keep(&old, "2").expect("keep");
    let root = old.root.to_str().expect("path");
    git(&old.project, &["worktree", "remove", "--force", root]);
    git(&old.project, &["reflog", "expire", "--expire=now", "--all"]);
    git(&old.project, &["gc", "-q", "--prune=now"]);
    let place = old.root.with_file_name("later");
    let why = create_from(&old, &kept, &place, "later", &Stop::default()).expect_err("gone");
    assert!(why.contains("no longer has the files"), "{why}");
    assert!(!place.exists());
}

#[test]
fn a_heap_of_new_files_is_not_kept() {
    let temp = tempdir().expect("temp");
    let old = thread(temp.path());
    let large = fs::File::create(old.root.join("large")).expect("file");
    large.set_len(super::MOST_BYTES + 1).expect("size");
    let why = keep(&old, "1").expect_err("too large");
    assert!(why.contains("too many new files"), "{why}");
    // One that Git is told to leave alone doesn't count.
    fs::rename(old.root.join("large"), old.root.join("secret")).expect("rename");
    keep(&old, "1").expect("keep");
}
