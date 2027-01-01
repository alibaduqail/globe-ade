use super::{Destination, MAX_PACK, Manifest, NOTE, Payload, destination, export, import, review};
use crate::git::{
    Stop, Target, Workspace,
    command::text,
    create,
    project::{init, tests::run},
    worktree::Checkout,
};
use globe_testing::script;
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

/// Two computers with a clone each, and a thread's worktree on the first.
struct Computers {
    _temp: TempDir,
    folder: PathBuf,
    thread: Target,
    project: PathBuf,
}

fn said(dir: &Path, args: &[&str]) -> String {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    text(dir, &args).unwrap()
}

fn status(dir: &Path) -> String {
    said(
        dir,
        &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
    )
}

fn named(dir: &Path) {
    run(dir, &["config", "user.name", "Mira"]);
    run(dir, &["config", "user.email", "mira@example.invalid"]);
    run(dir, &["config", "commit.gpgsign", "false"]);
}

fn write(dir: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn commit(dir: &Path, message: &str) {
    run(dir, &["add", "-A"]);
    run(dir, &["commit", "-q", "-m", message]);
}

impl Computers {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let origin = folder.join("origin");
        fs::create_dir(&origin).unwrap();
        init(&origin).unwrap();
        named(&origin);
        for (path, text) in [
            (".gitignore", "*.log\n"),
            ("both.txt", "first\n"),
            ("gone.txt", "gone\n"),
            ("kept.txt", "kept\n"),
            ("src/app.rs", "fn main() {}\n"),
            ("tool.sh", "echo\n"),
            ("turned/inner.txt", "inner\n"),
            ("unstaged.txt", "before\n"),
        ] {
            write(&origin, path, text);
        }
        commit(&origin, "Start");
        for name in ["laptop", "desktop"] {
            run(&folder, &["clone", "-q", "origin", name]);
            named(&folder.join(name));
        }
        let laptop = folder.join("laptop");
        let root = folder.join("thread");
        let tree = create(&laptop, &root, "globe/fix-login", None, &Stop::default()).unwrap();
        Self {
            thread: Target {
                project: laptop,
                root,
                tree,
            },
            project: folder.join("desktop"),
            folder,
            _temp: temp,
        }
    }

    fn here(&self) -> &Path {
        &self.thread.root
    }

    fn workspace(&self) -> Workspace {
        Workspace::from(&self.thread)
    }

    fn review(&self) -> Manifest {
        review(&self.workspace(), None).unwrap()
    }

    fn there(&self) -> PathBuf {
        self.folder.join("moved")
    }

    /// Commits, a file that is staged and then edited, a deletion and new files.
    fn work(&self) {
        let root = self.here();
        write(root, "src/app.rs", "fn main() { run() }\n");
        commit(root, "Unpushed");
        write(root, "both.txt", "staged\n");
        run(root, &["add", "both.txt"]);
        write(root, "both.txt", "staged, then edited\n");
        write(root, "unstaged.txt", "after\r\n");
        fs::remove_file(root.join("gone.txt")).unwrap();
        run(root, &["rm", "-q", "kept.txt"]);
        write(root, "new/picture.bin", [0, 159, 146, 150, b'\n']);
        write(root, "debug.log", "ignored");
    }

    fn sent(&self) -> (Payload, Destination) {
        let manifest = self.review();
        let payload = export(&self.workspace(), &manifest).unwrap();
        // Both go over the wire.
        let json = serde_json::to_vec(&payload).unwrap();
        assert!(json.len() <= 4 * 1024 * 1024);
        let payload: Payload = serde_json::from_slice(&json).unwrap();
        let approved = destination(&self.project, &payload.manifest).unwrap();
        (payload, approved)
    }

    fn untouched(&self, before: &str) {
        assert!(!self.there().exists());
        assert_eq!(said(&self.project, &["branch", "--list", "globe*"]), "");
        let list = said(&self.project, &["worktree", "list", "--porcelain"]);
        assert_eq!(list.matches("worktree ").count(), 1, "{list}");
        assert_eq!(said(&self.project, &["count-objects", "-v"]), before);
    }

    fn objects(&self) -> String {
        said(&self.project, &["count-objects", "-v"])
    }
}

#[test]
fn work_arrives_as_it_was_and_stays_where_it_came_from() {
    let both = Computers::new();
    both.work();
    let root = both.here();
    let before = (
        status(root),
        said(root, &["rev-parse", "HEAD"]),
        fs::read(Checkout::open(root).unwrap().git_dir.join("index")).unwrap(),
        said(&both.thread.project, &["for-each-ref"]),
        said(&both.thread.project, &["count-objects", "-v"]),
    );
    let (payload, approved) = both.sent();
    let manifest = &payload.manifest;
    assert_eq!(manifest.commits, 1);
    assert_eq!(manifest.branch.as_deref(), Some("globe/fix-login"));
    assert_eq!(manifest.base, both.thread.tree.start);
    let seen: Vec<_> = manifest
        .files
        .iter()
        .map(|f| {
            (
                f.path.as_str(),
                [f.staged, f.unstaged, f.untracked, f.binary],
                f.bytes,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("both.txt", [true, true, false, false], 20),
            ("gone.txt", [false, true, false, false], 0),
            ("kept.txt", [true, false, false, false], 0),
            ("new/picture.bin", [false, false, true, true], 5),
            ("unstaged.txt", [false, true, false, false], 7),
        ]
    );
    assert_eq!(manifest.bytes, 32);

    let moved = import(&both.project, &both.there(), &approved, &payload).unwrap();
    assert_eq!(moved.root, both.there());
    assert_eq!(moved.tree.start, manifest.base);
    assert!(moved.tree.branch.starts_with("globe/fix-login-"));
    assert!(Workspace::from(&moved).check().is_ok());
    assert_eq!(status(&moved.root), before.0);
    assert_eq!(said(&moved.root, &["rev-parse", "HEAD"]), before.1);
    assert_eq!(said(&moved.root, &["show", ":both.txt"]), "staged");
    assert_eq!(
        fs::read(moved.root.join("unstaged.txt")).unwrap(),
        b"after\r\n"
    );
    assert_eq!(
        fs::read(moved.root.join("new/picture.bin")).unwrap(),
        [0, 159, 146, 150, b'\n']
    );
    assert!(!moved.root.join("debug.log").exists());
    assert_eq!(status(&both.project), "");

    let after = (
        status(root),
        said(root, &["rev-parse", "HEAD"]),
        fs::read(Checkout::open(root).unwrap().git_dir.join("index")).unwrap(),
        said(&both.thread.project, &["for-each-ref"]),
        said(&both.thread.project, &["count-objects", "-v"]),
    );
    assert!(before == after, "the sender's checkout changed");
}

#[test]
fn modes_links_and_folders_that_became_files_arrive() {
    let both = Computers::new();
    let root = both.here();
    let tool = root.join("tool.sh");
    let mode = fs::metadata(&tool).unwrap().permissions().mode();
    fs::set_permissions(&tool, fs::Permissions::from_mode(mode | 0o100)).unwrap();
    fs::remove_dir_all(root.join("turned")).unwrap();
    write(root, "turned", "a file now");
    fs::remove_file(root.join("kept.txt")).unwrap();
    write(root, "kept.txt/deep/inside.txt", "a folder now");
    symlink("../both.txt", root.join("src/link")).unwrap();
    // Out of the index, but still on the disk.
    run(root, &["rm", "-q", "--cached", "both.txt"]);
    let (payload, approved) = both.sent();
    let entry = &payload.manifest.files[0];
    assert!(entry.path == "both.txt" && entry.staged && entry.untracked && !entry.unstaged);
    let moved = import(&both.project, &both.there(), &approved, &payload).unwrap();
    assert_eq!(status(&moved.root), status(root));
    let link = fs::read_link(moved.root.join("src/link")).unwrap();
    assert_eq!(link, Path::new("../both.txt"));
    assert!(moved.root.join("turned").is_file());
    let tool = fs::metadata(moved.root.join("tool.sh")).unwrap();
    assert!(tool.permissions().mode() & 0o100 != 0);
}

#[test]
fn only_the_chosen_files_move_and_commits_always_do() {
    let both = Computers::new();
    both.work();
    let workspace = both.workspace();
    let chosen = ["both.txt".to_owned()];
    let manifest = review(&workspace, Some(&chosen)).unwrap();
    let payload = export(&workspace, &manifest).unwrap();
    let approved = destination(&both.project, &manifest).unwrap();
    let moved = import(&both.project, &both.there(), &approved, &payload).unwrap();
    let there = status(&moved.root);
    assert!(
        there.contains(" both.txt") && there.split('\0').filter(|s| !s.is_empty()).count() == 1
    );
    assert!(moved.root.join("gone.txt").exists() && !moved.root.join("new").exists());

    let commits = review(&workspace, Some(&[])).unwrap();
    assert_eq!((commits.commits, commits.files.len()), (1, 0));
    for wrong in [
        &["debug.log"][..],
        &["../outside"],
        &["src/app.rs"],
        &["both.txt", "both.txt"],
    ] {
        let wrong: Vec<_> = wrong.iter().map(|path| (*path).to_owned()).collect();
        assert!(review(&workspace, Some(&wrong)).is_err(), "{wrong:?}");
    }
    // Half of a folder that became a file would not fit on the other side.
    fs::remove_dir_all(both.here().join("turned")).unwrap();
    write(both.here(), "turned", "a file now");
    assert!(review(&workspace, Some(&["turned".into()])).is_err());
}

#[test]
fn a_change_after_the_review_needs_another_one() {
    let both = Computers::new();
    both.work();
    let root = both.here();
    let workspace = both.workspace();
    let manifest = both.review();
    write(root, "late.txt", "new since");
    assert!(export(&workspace, &manifest).is_err());
    fs::remove_file(root.join("late.txt")).unwrap();
    assert!(export(&workspace, &manifest).is_ok());
    // As long as before, so only the content tells.
    write(root, "both.txt", "staged, then EDITED\n");
    assert!(export(&workspace, &manifest).is_err());
    write(root, "both.txt", "staged, then edited\n");
    run(root, &["add", "both.txt"]);
    assert!(export(&workspace, &manifest).is_err());

    let manifest = both.review();
    run(root, &["commit", "-q", "-m", "Later"]);
    assert!(export(&workspace, &manifest).is_err());

    // A file that wasn't chosen may change.
    write(root, "late.txt", "one");
    let manifest = review(&workspace, Some(&["late.txt".into()])).unwrap();
    write(root, "unstaged.txt", "again");
    assert!(export(&workspace, &manifest).is_ok());
}

#[test]
fn a_retry_returns_the_same_worktree_until_somebody_works_in_it() {
    let both = Computers::new();
    both.work();
    let (payload, approved) = both.sent();
    let again = || import(&both.project, &both.there(), &approved, &payload);
    let moved = again().unwrap();
    // The project may go on meanwhile.
    write(&both.project, "other.txt", "other");
    commit(&both.project, "Other");
    assert_eq!(again().unwrap(), moved);

    let other = Destination { id: "0".repeat(64) };
    assert!(import(&both.project, &both.there(), &other, &payload).is_err());
    write(&moved.root, "both.txt", "the agent's");
    assert!(again().is_err());
    assert_eq!(
        fs::read_to_string(moved.root.join("both.txt")).unwrap(),
        "the agent's"
    );
}

#[test]
fn an_interrupted_import_starts_over() {
    let both = Computers::new();
    both.work();
    let (payload, approved) = both.sent();
    let again = || import(&both.project, &both.there(), &approved, &payload);
    let moved = again().unwrap();
    // As a crash leaves it: without the note, and with half of the files.
    let note = Checkout::open(&moved.root).unwrap().git_dir.join(NOTE);
    fs::remove_file(note).unwrap();
    fs::remove_file(moved.root.join("both.txt")).unwrap();
    assert_eq!(again().unwrap(), moved);
    assert_eq!(status(&moved.root), status(both.here()));
    // Or only the branch is there.
    let path = moved.root.to_str().unwrap();
    run(&both.project, &["worktree", "remove", "--force", path]);
    assert_eq!(again().unwrap(), moved);
}

#[test]
fn a_project_that_changed_since_the_approval_gets_nothing() {
    let both = Computers::new();
    both.work();
    let (payload, approved) = both.sent();
    write(&both.project, "other.txt", "other");
    commit(&both.project, "Other");
    let before = both.objects();
    assert!(import(&both.project, &both.there(), &approved, &payload).is_err());
    both.untouched(&before);

    // Another clone is another destination.
    run(&both.folder, &["clone", "-q", "origin", "third"]);
    let third = both.folder.join("third");
    let approved = destination(&both.project, &payload.manifest).unwrap();
    assert!(import(&third, &both.there(), &approved, &payload).is_err());
    both.untouched(&before);
}

#[test]
fn a_computer_without_the_shared_commit_is_told_which_one() {
    let both = Computers::new();
    let laptop = &both.thread.project;
    write(laptop, "pushed.txt", "pushed");
    commit(laptop, "Pushed");
    run(laptop, &["push", "-q", "origin", "HEAD:refs/heads/next"]);
    let base = said(laptop, &["rev-parse", "HEAD"]);
    run(both.here(), &["reset", "-q", "--hard", &base]);
    both.work();
    let manifest = both.review();
    assert_eq!((&manifest.base, manifest.commits), (&base, 1));
    let why = destination(&both.project, &manifest).unwrap_err();
    assert!(why.contains(&base[..12]), "{why}");
    run(&both.project, &["fetch", "-q"]);
    assert!(destination(&both.project, &manifest).is_ok());

    let unrelated = both.folder.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    init(&unrelated).unwrap();
    assert!(destination(&unrelated, &manifest).is_err());
}

#[test]
fn a_changed_payload_leaves_nothing_behind() {
    let both = Computers::new();
    both.work();
    let (payload, approved) = both.sent();
    let before = both.objects();
    let refused = |payload: &Payload| {
        assert!(import(&both.project, &both.there(), &approved, payload).is_err());
        both.untouched(&before);
    };
    let changed = |change: &dyn Fn(&mut Manifest)| {
        let mut payload = payload.clone();
        change(&mut payload.manifest);
        // Whoever changes it can name it anew.
        payload.manifest.id = payload.manifest.digest().unwrap();
        refused(&payload);
        // Even if the receiver approved that, the pack has to agree.
        if let Ok(approved) = destination(&both.project, &payload.manifest) {
            assert!(import(&both.project, &both.there(), &approved, &payload).is_err());
            both.untouched(&before);
        }
    };
    changed(&|m| m.files[0].path = "../both.txt".into());
    changed(&|m| m.files[0].path = ".GIT/hooks/post-checkout".into());
    changed(&|m| m.files[0].unstaged = false);
    changed(&|m| m.files[3].binary = false);
    changed(&|m| _ = m.files.remove(0));
    changed(&|m| m.commits = 0);
    changed(&|m| m.head = m.base.clone());
    changed(&|m| m.snapshot = m.head.clone());
    changed(&|m| m.base = "--all".into());
    changed(&|m| m.requires.clear());

    let mut renamed = payload.clone();
    renamed.manifest.branch = Some("main".into());
    refused(&renamed);
    for pack in [
        String::new(),
        "not base64!".into(),
        payload.pack[..payload.pack.len() / 8 * 4].to_owned(),
        "A".repeat(MAX_PACK * 2),
    ] {
        refused(&Payload {
            pack,
            ..payload.clone()
        });
    }
    assert!(!format!("{payload:?}").contains(&payload.pack[..40]));
}

#[test]
fn the_new_worktree_goes_only_to_a_free_place_outside_the_project() {
    let both = Computers::new();
    both.work();
    let (payload, approved) = both.sent();
    let before = both.objects();
    let full = both.folder.join("full");
    write(&full, "mine.txt", "mine");
    let link = both.folder.join("link");
    symlink(&full, &link).unwrap();
    let inside = both.folder.join("into");
    symlink(&both.project, &inside).unwrap();
    for root in [
        PathBuf::from("relative"),
        both.folder.join("missing/moved"),
        both.folder.join("full/../moved"),
        both.project.join("moved"),
        both.project.join(".git/moved"),
        inside.join("moved"),
        both.folder.clone(),
        both.project.clone(),
        full.clone(),
        link,
    ] {
        let moved = import(&both.project, &root, &approved, &payload);
        assert!(moved.is_err(), "{}", root.display());
        both.untouched(&before);
    }
    assert_eq!(fs::read_to_string(full.join("mine.txt")).unwrap(), "mine");
}

#[test]
fn no_hook_and_no_filter_runs_on_either_side() {
    let both = Computers::new();
    let ran = both.folder.join("ran");
    let source = format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display());
    let program = both.folder.join("program");
    script(&program, &source);
    let program = program.to_str().unwrap();
    write(both.here(), ".gitattributes", "*.txt filter=own\n");
    both.work();
    for project in [&both.thread.project, &both.project] {
        for hook in [
            "post-checkout",
            "reference-transaction",
            "post-index-change",
        ] {
            fs::create_dir_all(project.join(".git/hooks")).unwrap();
            script(&project.join(".git/hooks").join(hook), &source);
        }
        for (key, value) in [
            ("filter.own.clean", program),
            ("filter.own.smudge", program),
            ("filter.own.process", program),
            ("filter.own.required", "true"),
            ("core.fsmonitor", program),
            ("hook.own.command", program),
            ("hook.own.event", "post-checkout"),
        ] {
            run(project, &["config", key, value]);
        }
    }
    let _ = fs::remove_file(&ran);
    let (payload, approved) = both.sent();
    let moved = import(&both.project, &both.there(), &approved, &payload).unwrap();
    assert!(!ran.exists());
    assert_eq!(
        fs::read(moved.root.join("unstaged.txt")).unwrap(),
        b"after\r\n"
    );
}

#[test]
fn what_cannot_move_whole_is_refused() {
    let both = Computers::new();
    let root = both.here();
    let refused = |what: &str| {
        assert!(review(&both.workspace(), None).is_err(), "{what}");
    };
    symlink("/etc/hosts", root.join("link")).unwrap();
    refused("a link to another place");
    fs::remove_file(root.join("link")).unwrap();
    symlink("../../outside", root.join("src/link")).unwrap();
    refused("a link above the checkout");
    fs::remove_file(root.join("src/link")).unwrap();

    write(root, "hidden\u{202e}txt", "x");
    refused("a name that reads as another one");
    fs::remove_file(root.join("hidden\u{202e}txt")).unwrap();

    fs::create_dir(root.join("nested")).unwrap();
    init(&root.join("nested")).unwrap();
    refused("a repository inside");
    fs::remove_dir_all(root.join("nested")).unwrap();

    let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:0\nsize 1\n";
    write(root, "large.bin", pointer);
    refused("a file that Git LFS has");
    fs::remove_file(root.join("large.bin")).unwrap();

    run(root, &["update-index", "--assume-unchanged", "kept.txt"]);
    write(root, "kept.txt", "nobody sees this");
    refused("an edit that Git hides");
    run(root, &["update-index", "--no-assume-unchanged", "kept.txt"]);

    // Bytes that don't compress.
    let (mut noise, mut seed) = (Vec::with_capacity(MAX_PACK + 4096), 1u64);
    while noise.len() < MAX_PACK + 4096 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        noise.extend(seed.to_le_bytes());
    }
    write(root, "noise", &noise);
    refused("more than a payload holds");
    fs::remove_file(root.join("noise")).unwrap();
    assert!(review(&both.workspace(), None).is_ok());

    let repository = Workspace::repository(&both.project).unwrap();
    assert!(review(&repository, None).is_err());
}

#[test]
fn a_checkout_in_the_middle_of_a_merge_stays() {
    let both = Computers::new();
    let root = both.here();
    run(root, &["switch", "-q", "-c", "other"]);
    write(root, "both.txt", "theirs\n");
    commit(root, "Theirs");
    run(root, &["switch", "-q", "globe/fix-login"]);
    write(root, "both.txt", "ours\n");
    commit(root, "Ours");
    let merge = ["merge", "-q", "other"].map(OsStr::new);
    assert!(text(root, &merge).is_err());
    assert!(review(&both.workspace(), None).is_err());
    run(root, &["checkout", "-q", "--ours", "both.txt"]);
    run(root, &["add", "both.txt"]);
    // Nothing is in conflict now, but the merge isn't committed.
    assert!(review(&both.workspace(), None).is_err());
    run(root, &["commit", "-q", "-m", "Merged"]);
    assert_eq!(both.review().commits, 3);
}

#[test]
fn a_thread_in_the_project_itself_moves_too() {
    let both = Computers::new();
    let laptop = &both.thread.project;
    write(laptop, "both.txt", "in the project\n");
    let workspace = Workspace::Project(laptop.clone());
    let manifest = review(&workspace, None).unwrap();
    assert_eq!(manifest.commits, 0);
    assert_eq!(manifest.base, manifest.head);
    let payload = export(&workspace, &manifest).unwrap();
    let approved = destination(&both.project, &manifest).unwrap();
    let moved = import(&both.project, &both.there(), &approved, &payload).unwrap();
    assert_eq!(
        fs::read_to_string(moved.root.join("both.txt")).unwrap(),
        "in the project\n"
    );
    // What arrived can move on from there.
    let back = Workspace::from(&moved);
    assert_eq!(review(&back, None).unwrap().files, manifest.files);
}
