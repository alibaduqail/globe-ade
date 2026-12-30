use super::{Saved, Snapshot, read};
use crate::git::Workspace;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};

struct Project {
    folder: tempfile::TempDir,
    path: PathBuf,
}

impl Project {
    fn new(contents: impl AsRef<[u8]>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("src")).unwrap();
        let path = folder.path().join("src/file.rs");
        fs::write(&path, contents).unwrap();
        Self { folder, path }
    }

    fn open(&self, name: &str) -> Result<Snapshot, String> {
        read(
            &Workspace::Project(self.folder.path().into()),
            self.folder.path(),
            Path::new(name),
        )
    }

    fn edit(&self) -> Snapshot {
        self.open("src/file.rs").unwrap()
    }

    fn git(&self, args: &[&str]) {
        let status = Command::new("/usr/bin/git")
            .current_dir(self.folder.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }

    fn only(&self, expected: &str) {
        assert_eq!(fs::read_to_string(&self.path).unwrap(), expected);
        assert_eq!(
            fs::read_dir(self.path.parent().unwrap()).unwrap().count(),
            1
        );
    }
}

fn save(file: &Snapshot, text: &str) -> Snapshot {
    let Saved::Written(saved) = file.save(text, || true).unwrap() else {
        panic!("unchanged file reported a conflict");
    };
    saved
}

#[test]
fn equal_files_in_two_folders_do_not_authorize_the_other_checkout() {
    let left = Project::new("same");
    let right = Project::new("same");
    let target = Workspace::Project(left.folder.path().into());
    let result = read(&target, right.folder.path(), Path::new("src/file.rs"));
    assert!(result.is_err());
    left.only("same");
    right.only("same");
}

#[test]
fn a_save_round_trips_bom_line_endings_whitespace_and_executable_permissions() {
    let project = Project::new("\u{feff}a\r\nb \t\r\n");
    const EXECUTABLE: u32 = 0o751;
    fs::set_permissions(&project.path, fs::Permissions::from_mode(EXECUTABLE)).unwrap();
    let initial = project.edit();
    assert_eq!(initial.raw(), "\u{feff}a\r\nb \t\r\n");
    assert_eq!(initial.text(), "a\nb \t\n");
    assert!(initial.matches_preview("\u{feff}a\r\nb \t\r\n"));
    assert!(initial.matches_preview("\u{feff}a\nb \t\n"));
    assert!(!initial.matches_preview("\u{feff}a\nb"));
    assert_eq!(initial.encoded("α\n  b \t").unwrap(), "\u{feff}α\r\n  b \t");
    project.only(initial.raw());
    let next = save(&initial, "α\n  b \t");
    assert_eq!(next.raw(), "\u{feff}α\r\n  b \t");
    assert!(initial.same_target(&next));
    assert!(next == project.edit());
    project.only("\u{feff}α\r\n  b \t");
    let last = save(&next, "α\nβ\n\n");
    assert_eq!(last.text(), "α\nβ\n\n");
    project.only("\u{feff}α\r\nβ\r\n\r\n");
    assert_eq!(
        fs::metadata(&project.path).unwrap().mode() & 0o7777,
        EXECUTABLE
    );
}

#[test]
fn plain_text_can_start_or_end_empty() {
    let project = Project::new("");
    let next = save(&project.edit(), "line 1\nline 2\n");
    project.only("line 1\nline 2\n");
    save(&next, "");
    project.only("");
}

#[test]
fn changed_bytes_and_atomic_replacements_require_a_new_baseline() {
    let project = Project::new("before");
    let original = project.edit();
    fs::write(&project.path, "writer").unwrap();
    let Saved::Changed(changed) = original.save("mine", || true).unwrap() else {
        panic!("lost writer")
    };
    project.only("writer");
    assert_eq!(changed.text(), "writer");
    let replacement = project.path.with_extension("replacement");
    fs::write(&replacement, "writer").unwrap();
    fs::rename(replacement, &project.path).unwrap();
    let Saved::Changed(latest) = changed.save("mine", || true).unwrap() else {
        panic!("lost replacement")
    };
    assert!(changed.same_target(&latest) && changed != latest);
    project.only("writer");
    save(&latest, "mine");
    project.only("mine");
}

#[test]
fn late_thread_move_cancels_the_exchange_and_cleans_up() {
    let project = Project::new("old");
    let file = project.edit();
    assert!(file.save("new", || false).is_err());
    project.only("old");
    assert!(project.edit() == file);
}

#[test]
fn a_write_between_the_check_and_exchange_survives_at_the_reported_path() {
    let project = Project::new("old");
    let result = project.edit().save("my draft", || {
        fs::write(&project.path, "other writer").unwrap();
        true
    });
    let Err(warning) = result else {
        panic!("unexpected exchange went unreported")
    };
    assert_eq!(fs::read_to_string(&project.path).unwrap(), "my draft");
    let entries = fs::read_dir(project.path.parent().unwrap()).unwrap();
    let mut others = entries
        .map(|e| e.unwrap().path())
        .filter(|p| *p != project.path);
    let recovery = others.next().expect("kept other writer");
    assert!(others.next().is_none());
    assert!(warning.contains(recovery.file_name().unwrap().to_str().unwrap()));
    assert!(warning.contains("file.rs"));
    assert_eq!(fs::read_to_string(recovery).unwrap(), "other writer");
}

#[test]
fn a_redirect_during_exchange_cannot_send_the_edit_through_a_link() {
    let project = Project::new("old");
    let src = project.folder.path().join("src");
    let moved = project.folder.path().join("moved");
    let outside = tempfile::tempdir().unwrap();
    let protected = outside.path().join("file.rs");
    fs::write(&protected, "outside").unwrap();
    let result = project.edit().save("draft", || {
        fs::rename(&src, &moved).unwrap();
        symlink(outside.path(), &src).unwrap();
        true
    });
    let Err(warning) = result else {
        panic!("the parent changed during Save")
    };
    assert_eq!(fs::read_to_string(protected).unwrap(), "outside");
    assert_eq!(fs::read_to_string(moved.join("file.rs")).unwrap(), "draft");
    let recovery = fs::read_dir(&moved)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p != &moved.join("file.rs"))
        .unwrap();
    assert!(warning.contains(recovery.canonicalize().unwrap().to_str().unwrap()));
    assert_eq!(fs::read_to_string(recovery).unwrap(), "old");
}

#[test]
fn a_moved_parent_or_root_is_never_an_acceptable_replacement() {
    let project = Project::new("first");
    let file = project.edit();
    let src = project.folder.path().join("src");
    let old = project.folder.path().join("old");
    fs::rename(&src, &old).unwrap();
    fs::create_dir(&src).unwrap();
    fs::rename(old.join("file.rs"), &project.path).unwrap();
    assert!(!file.same_target(&project.edit()));
    assert!(file.save("wrong", || true).is_err());
    project.only("first");

    let file = project.edit();
    let elsewhere = tempfile::tempdir().unwrap();
    let root = project.folder.path();
    fs::rename(root, elsewhere.path().join("old-root")).unwrap();
    fs::create_dir(root).unwrap();
    fs::rename(elsewhere.path().join("old-root/src"), &src).unwrap();
    assert!(!file.same_target(&project.edit()));
    assert!(file.save("wrong", || true).is_err());
    project.only("first");
}

#[test]
fn links_missing_files_and_git_metadata_stay_closed() {
    let project = Project::new("source");
    let file = project.edit();
    let folder = project.folder.path();
    let other = folder.join("other");
    fs::hard_link(&project.path, &other).unwrap();
    assert!(project.open("src/file.rs").is_err());
    assert!(file.save("no", || true).is_err());
    fs::remove_file(&project.path).unwrap();
    assert!(file.save("no", || true).is_err());
    symlink(&other, &project.path).unwrap();
    symlink(folder, folder.join("alias")).unwrap();
    fs::create_dir(folder.join("src/.GiT")).unwrap();
    fs::write(folder.join("src/.GiT/HEAD"), "ref").unwrap();
    assert!(project.open("other").is_ok());
    assert!(
        read(
            &Workspace::Project(folder.join("alias")),
            &folder.join("alias"),
            Path::new("other")
        )
        .is_err()
    );
    for name in [
        "src/file.rs",
        "alias/other",
        "src/.GiT/HEAD",
        "src/../other",
        "src",
        "/etc/hosts",
    ] {
        assert!(project.open(name).is_err(), "{name}");
    }
    assert!(file.save("no", || true).is_err());
    assert!(project.path.is_symlink());
    assert_eq!(fs::read_to_string(other).unwrap(), "source");
}

#[test]
fn no_partial_or_lossy_text_enters_a_snapshot_or_replaces_a_file() {
    let project = Project::new("old");
    let file = project.edit();
    let packed = "x".repeat(10_001);
    let huge = "abc\n".repeat(1024 * 1024 + 1);
    for text in ["ab\0c", "hello\rthere", "a\r\nb\nc", &packed, &huge] {
        assert!(file.encoded(text).is_err());
        assert!(file.save(text, || true).is_err());
        project.only("old");
        fs::write(&project.path, text).unwrap();
        assert!(project.open("src/file.rs").is_err());
        assert!(file.save("new", || true).is_err());
        assert_eq!(fs::read_to_string(&project.path).unwrap(), text);
        fs::write(&project.path, "old").unwrap();
    }
    fs::write(&project.path, [0xff]).unwrap();
    assert!(file.save("new", || true).is_err());
    assert_eq!(fs::read(&project.path).unwrap(), [0xff]);
}

#[test]
fn changed_permissions_are_never_silently_replaced() {
    let project = Project::new("old");
    let file = project.edit();
    let changed = fs::metadata(&project.path).unwrap().mode() ^ 0o100;
    fs::set_permissions(&project.path, fs::Permissions::from_mode(changed)).unwrap();
    assert!(matches!(file.save("new", || true), Ok(Saved::Changed(_))));
    for mode in [0o400, 0o4600] {
        fs::set_permissions(&project.path, fs::Permissions::from_mode(mode)).unwrap();
        assert!(file.save("new", || true).is_err());
        project.only("old");
    }
}

#[test]
fn extended_metadata_blocks_an_unsafe_replacement() {
    let project = Project::new("old");
    let file = project.edit();
    let fd = fs::File::open(&project.path).unwrap();
    let result = rustix::fs::fsetxattr(
        &fd,
        "user.globe-test",
        b"value",
        rustix::fs::XattrFlags::CREATE,
    );
    if result == Err(rustix::io::Errno::NOTSUP) {
        return;
    }
    result.unwrap();
    assert!(file.save("new", || true).is_err());
    project.only("old");
}

#[cfg(target_os = "macos")]
#[test]
fn a_mac_acl_is_not_an_ordinary_permission_bit() {
    let project = Project::new("old");
    let file = project.edit();
    let status = Command::new("/bin/chmod")
        .args(["+a", "everyone deny execute"])
        .arg(&project.path)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(file.save("new", || true).is_err());
    project.only("old");
}

#[test]
fn unborn_branches_detached_heads_and_new_commits_are_distinct() {
    let project = Project::new("content");
    project.git(&["init", "-q", "-b", "trunk"]);
    let unborn = project.edit();
    project.git(&["symbolic-ref", "HEAD", "refs/heads/other"]);
    assert!(unborn.save("x", || true).is_err());
    let on_other = save(&project.edit(), "text");
    project.git(&["commit", "-qm", "first", "--allow-empty"]);
    assert!(on_other.save("x", || true).is_err());
    let committed = project.edit();
    project.git(&["checkout", "-qb", "third"]);
    assert!(committed.save("x", || true).is_err());
    let branch = project.edit();
    project.git(&["checkout", "-q", "--detach"]);
    assert!(branch.save("x", || true).is_err());
    let detached = save(&project.edit(), "saved detached");
    project.git(&["commit", "-qm", "second", "--allow-empty"]);
    assert!(detached.save("x", || true).is_err());
    project.only("saved detached");
}
