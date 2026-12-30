use crate::git::{
    Area, Change, Changes, Lines, Stop, Target, Workspace, changes, command::text, create, diff,
    discard, recheck, stage, unstage,
};
use globe_testing::script;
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
    let tree =
        create(&project, &root, "globe/task", None, &Stop::default()).expect("linked worktree");
    (
        dir,
        Target {
            project,
            root,
            tree,
        },
    )
}

type Row = (Area, char, String);

fn row(area: Area, kind: char, path: &str) -> Row {
    (area, kind, path.into())
}

/// What the page lists.
fn rows(target: &Target) -> Vec<Row> {
    let files = changes(target).expect("status").files.into_iter();
    files
        .map(|f| (f.area, f.kind, f.path.to_str().expect("UTF-8").into()))
        .collect()
}

/// A change as the page has it, with the text it shows for it.
fn shown(target: &Target, area: Area, path: &str) -> (Change, Result<String, String>) {
    let files = changes(target).expect("status").files;
    let file = files
        .iter()
        .find(|f| f.area == area && f.path == Path::new(path));
    let preview = diff(target, file.expect("a listed change")).expect("preview");
    (preview.change, preview.patch)
}

fn commit(target: &Target, message: &str) -> Result<(), String> {
    let reviewed = changes(target)?;
    super::commit(target, message, &reviewed, &Stop::default())
}

fn push(target: &Target, reviewed: &Changes) -> Result<(), String> {
    super::push(target, reviewed, &Stop::default())
}

/// Commits everything in a checkout.
fn save(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-m", message]);
}

/// A thread without a copy works where the user and other threads do.
#[test]
fn the_project_folder_lists_what_is_not_committed_and_nobodys_commits() {
    let (_dir, target) = fixture();
    let source = target.project.parent().expect("the checkout").to_owned();
    fs::write(source.join("shared"), "mine\n").expect("edit");
    save(&source, "Mine");
    fs::write(target.project.join("code"), "edited\n").expect("edit");
    fs::write(source.join("new"), "new\n").expect("new file");
    let place = Workspace::Project(target.project.clone());
    let listed = || changes(&place).expect("status");
    let find = |path: &str| {
        let files = listed().files;
        let file = files.into_iter().find(|file| file.path == Path::new(path));
        file.expect("a listed change")
    };
    let found = listed();
    assert_eq!((found.commits, found.branch.as_deref()), (0, Some("main")));
    let areas: Vec<_> = found
        .files
        .iter()
        .map(|file| (file.area, file.kind))
        .collect();
    assert_eq!(areas, [(Area::Working, '?'), (Area::Working, 'M')]);

    stage(&place, &[find("project/code")]).expect("stage");
    let staged = recheck(&place, &found, &[find("project/code")]).expect("the list after that");
    super::commit(&place, "From Globe", &staged, &Stop::default()).expect("commit");
    assert_eq!(git(&source, &["log", "-1", "--format=%s"]), "From Globe");
    let new = diff(&place, &find("new")).expect("preview");
    assert!(new.patch.expect("text").contains("+new\n"));
    discard(&place, &new.change).expect("delete");
    assert!(!source.join("new").exists() && listed().files.is_empty());
    // The copy of another thread saw none of that.
    assert_eq!(rows(&target), []);

    // Another thread's work is going in, and a hook of the project takes its time.
    fs::write(source.join("mine"), "mine\n").expect("new file");
    let busy = fs::File::open(source.join(".git")).expect("repository");
    busy.lock().expect("lock");
    for refused in [
        stage(&place, &[find("mine")]),
        discard(&place, &find("mine")),
        super::commit(&place, "Now", &listed(), &Stop::default()),
    ] {
        assert!(
            refused
                .unwrap_err()
                .contains("for another thread right now")
        );
    }
    drop(busy);
    stage(&place, &[find("mine")]).expect("stage");
    let commit = || super::commit(&place, "Now", &listed(), &Stop::default());
    // A commit would become the user's merge, or belong to no branch.
    let head = git(&source, &["rev-parse", "HEAD"]);
    fs::write(source.join(".git/MERGE_HEAD"), format!("{head}\n")).expect("merge");
    assert!(commit().unwrap_err().contains("in the middle of a merge"));
    fs::remove_file(source.join(".git/MERGE_HEAD")).expect("no merge");
    git(&source, &["switch", "-q", "--detach"]);
    assert!(commit().unwrap_err().contains("isn’t on a branch"));
    git(&source, &["switch", "-q", "main"]);
    commit().expect("commit");

    // A copy is still never the folder that the user works in.
    let wrong = Target {
        root: source,
        ..target
    };
    assert!(changes(&wrong).is_err());
}

#[test]
fn stage_and_discard_require_the_reviewed_index_content_and_mode() {
    for (mode, source) in [("100644", "HEAD:project/code"), ("100755", "HEAD:shared")] {
        let (_dir, target) = fixture();
        let root = &target.root;
        let file = root.join("shared");
        fs::write(&file, "working edit\n").expect("edit");
        let (change, patch) = shown(&target, Area::Working, "shared");
        assert!(patch.expect("patch").contains("-start\n+working edit\n"));

        let oid = git(root, &["rev-parse", source]);
        git(root, &["update-index", "--cacheinfo", mode, &oid, "shared"]);
        let index = || git(root, &["ls-files", "--stage", "--", "shared"]);
        let staged = index();
        assert!(stage(&target, std::slice::from_ref(&change)).is_err());
        assert_eq!(index(), staged);
        assert!(discard(&target, &change).is_err());
        assert_eq!(
            fs::read_to_string(&file).expect("kept edit"),
            "working edit\n"
        );
        assert_eq!(index(), staged);
    }
}

#[test]
fn partial_staging_and_discard_keep_the_index_and_original_checkout_intact() {
    let (_dir, target) = fixture();
    let path = target.root.join("shared");
    fs::write(&path, "index\n").expect("edit");
    stage(&target, &[shown(&target, Area::Working, "shared").0]).expect("stage");
    fs::write(&path, "working\n").expect("edit again");
    assert_eq!(
        rows(&target),
        [
            row(Area::Working, 'M', "shared"),
            row(Area::Staged, 'M', "shared")
        ]
    );
    let (working, patch) = shown(&target, Area::Working, "shared");
    assert!(patch.expect("working patch").contains("-index\n+working\n"));
    let (staged, cached) = shown(&target, Area::Staged, "shared");
    let cached = cached.expect("staged patch");
    assert!(cached.contains("-start\n+index\n"));
    assert!(discard(&target, &staged).is_err());
    fs::write(&path, "newer\n").expect("concurrent edit");
    assert!(discard(&target, &working).is_err());
    assert_eq!(fs::read_to_string(&path).expect("kept edit"), "newer\n");
    discard(&target, &shown(&target, Area::Working, "shared").0).expect("restore from index");
    assert_eq!(fs::read_to_string(&path).expect("restored"), "index\n");
    fs::write(&path, "unstaged\n").expect("edit before commit");
    assert!(commit(&target, "  ").is_err());
    commit(&target, "Commit staged work").expect("commit");
    assert_eq!(changes(&target).expect("committed status").commits, 1);
    assert_eq!(
        rows(&target),
        [
            row(Area::Working, 'M', "shared"),
            row(Area::Committed, 'M', "shared")
        ]
    );
    assert_eq!(shown(&target, Area::Committed, "shared").1, Ok(cached));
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
        let (change, patch) = shown(&target, Area::Working, name);
        assert!(patch.expect("untracked patch").contains("+new\n"));
        stage(&target, &[change]).expect("add just this file");
        let status = rows(&target);
        assert_eq!(status.len(), 3);
        assert_eq!(status[2], row(Area::Staged, 'A', name));
        assert_eq!(status[1].0, Area::Working);
        unstage(&target, &[shown(&target, Area::Staged, name).0]).expect("unstage");
        assert_eq!(
            fs::read_to_string(target.root.join(name)).expect("kept"),
            "new\n"
        );
    }
    discard(&target, &shown(&target, Area::Working, ":(glob)*").0).expect("delete");
    assert!(!target.root.join(":(glob)*").exists());
    assert_eq!(rows(&target).len(), 2);
}

#[test]
fn restore_deleted_files_without_replacing_directories_or_leaving_the_checkout() {
    let (dir, target) = fixture();
    let path = target.root.join("shared");
    fs::remove_file(&path).expect("simulate deletion");
    let (deleted, _) = shown(&target, Area::Working, "shared");
    assert_eq!(deleted.kind, 'D');
    discard(&target, &deleted).expect("restore");
    assert_eq!(fs::read_to_string(&path).expect("restored file"), "start\n");
    fs::remove_file(&path).expect("second deletion");
    fs::create_dir(&path).expect("replace with directory");
    fs::write(path.join("keep"), "untracked").expect("nested file");
    assert!(discard(&target, &deleted).is_err());
    assert!(stage(&target, &[deleted]).is_err());
    assert_eq!(
        fs::read_to_string(path.join("keep")).expect("kept"),
        "untracked"
    );
    // A folder that turned into a link after the list was read.
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).expect("outside folder");
    fs::write(outside.join("keep"), "private").expect("outside file");
    let (inside, _) = shown(&target, Area::Working, "shared/keep");
    fs::remove_dir_all(&path).expect("remove folder");
    symlink(&outside, &path).expect("symlink");
    for wrong in ["shared/keep", "../outside/keep", ".git", "source"] {
        let mut change = inside.clone();
        change.path = wrong.into();
        assert!(diff(&target, &change).is_err(), "{wrong}");
        assert!(stage(&target, std::slice::from_ref(&change)).is_err());
        assert!(discard(&target, &change).is_err());
    }
    assert_eq!(
        fs::read_to_string(outside.join("keep")).expect("outside intact"),
        "private"
    );
}

#[test]
fn moving_a_file_back_never_replaces_what_took_its_place() {
    let (_dir, target) = fixture();
    let root = &target.root;
    fs::create_dir(root.join("folder")).expect("folder");
    fs::write(root.join("folder/code"), "original\n").expect("file");
    save(root, "A folder");
    fs::write(root.join(".gitignore"), "*.env\nfolder\n").expect("ignore");
    save(root, "Ignore");
    // `shared` is a folder now, with the old file and a secret in it.
    fs::rename(root.join("shared"), root.join("old")).expect("move away");
    fs::create_dir(root.join("shared")).expect("folder");
    fs::rename(root.join("old"), root.join("shared/first")).expect("move in");
    fs::write(root.join("shared/local.env"), "secret").expect("ignored file");
    let (moved, _) = shown(&target, Area::Working, "shared/first");
    assert_eq!(moved.from.as_deref(), Some(Path::new("shared")));
    let why = discard(&target, &moved).expect_err("the folder is in the way");
    assert!(why.contains("Move shared away first"), "{why}");
    let read = |file: &str| fs::read_to_string(root.join(file)).expect(file);
    assert_eq!(read("shared/local.env"), "secret");
    assert_eq!(read("shared/first"), "start\n");

    // An ignored file where the folder of the old file was.
    fs::rename(root.join("folder/code"), root.join("code")).expect("move out");
    fs::remove_dir(root.join("folder")).expect("empty folder");
    fs::write(root.join("folder"), "mine").expect("ignored file");
    let (moved, _) = shown(&target, Area::Working, "code");
    assert_eq!(moved.from.as_deref(), Some(Path::new("folder/code")));
    assert!(discard(&target, &moved).is_err());
    assert_eq!(read("folder"), "mine");
    assert_eq!(read("code"), "original\n");
}

#[test]
fn a_link_is_shown_staged_and_discarded_as_a_link() {
    let (dir, target) = fixture();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).expect("outside folder");
    fs::write(outside.join("null"), "private").expect("outside file");
    symlink(&outside, target.root.join("new")).expect("new link");
    fs::remove_file(target.root.join("shared")).expect("remove");
    symlink("project/code", target.root.join("shared")).expect("link in place of a file");
    let (new, patch) = shown(&target, Area::Working, "new");
    let patch = patch.expect("the link itself");
    assert!(patch.contains(&format!("+{}\n", outside.display())));
    assert!(!patch.contains("private"));
    let (typed, patch) = shown(&target, Area::Working, "shared");
    assert_eq!(typed.kind, 'T');
    assert!(patch.expect("both types").contains("+project/code\n"));
    stage(&target, &[new, typed]).expect("stage");
    assert_eq!(git(&target.root, &["show", ":shared"]), "project/code");
    unstage(&target, &[shown(&target, Area::Staged, "new").0]).expect("unstage");
    discard(&target, &shown(&target, Area::Working, "new").0).expect("delete the link");
    assert!(outside.join("null").exists());
    let (staged, _) = shown(&target, Area::Staged, "shared");
    unstage(&target, &[staged]).expect("unstage");
    discard(&target, &shown(&target, Area::Working, "shared").0).expect("restore");
    assert!(!target.root.join("shared").is_symlink());
}

#[test]
fn a_submodule_is_staged_at_its_commit_and_a_stray_repository_is_not() {
    let (dir, target) = fixture();
    let library = dir.path().join("library");
    let scratch = [
        "-c",
        "user.name=Globe",
        "-c",
        "user.email=t@example.invalid",
    ];
    git(dir.path(), &["init", "-b", "main", "library"]);
    let empty = |root: &Path, message| {
        let commit = ["commit", "--allow-empty", "--no-gpg-sign", "-m", message];
        git(root, &[&scratch[..], &commit].concat());
    };
    empty(&library, "one");
    let library = library.to_str().expect("path");
    let allow = ["-c", "protocol.file.allow=always"];
    let add = ["submodule", "add", "--quiet", library, "module"];
    git(&target.root, &[&allow[..], &add].concat());
    git(&target.root, &["commit", "-m", "Add module"]);
    let module = target.root.join("module");
    empty(&module, "two");
    let (change, patch) = shown(&target, Area::Working, "module");
    assert!(patch.expect("commits").contains("+Subproject commit "));
    assert!(discard(&target, &change).is_err());
    empty(&module, "three");
    let stale = stage(&target, &[change]).expect_err("another commit");
    assert!(
        stale.starts_with("module changed after it was shown."),
        "{stale}"
    );
    stage(&target, &[shown(&target, Area::Working, "module").0]).expect("stage");
    assert_eq!(rows(&target)[0], row(Area::Staged, 'M', "module"));
    commit(&target, "Bump module").expect("commit");
    fs::write(module.join("loose"), "").expect("work inside");
    let inside = stage(&target, &[shown(&target, Area::Working, "module").0]);
    assert!(
        inside
            .expect_err("its own work")
            .contains("changes of its own")
    );
    fs::remove_file(module.join("loose")).expect("clean");

    git(&target.root, &["init", "stray"]);
    let files = changes(&target).expect("status").files;
    assert_eq!(files[0].path, Path::new("stray/"));
    assert!(
        stage(&target, &files[..1])
            .expect_err("stray")
            .contains("of its own")
    );
    assert!(discard(&target, &files[0]).is_err());
    assert!(target.root.join("stray/.git").exists());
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
    let files = changes(&target).expect("status").files;
    let deleted = files
        .iter()
        .find(|f| f.kind == 'D' && f.area == Area::Staged);
    assert!(unstage(&target, std::slice::from_ref(deleted.expect("deleted"))).is_err());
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
    fs::write(&path, "text\n").expect("text");
    let (change, patch) = shown(&target, Area::Working, "shared");
    assert!(patch.expect("built-in diff").contains("+text\n"));
    for data in [
        b"bin\0ary".to_vec(),
        vec![0xff],
        vec![b'a'; 3 << 20],
        vec![b'\n'; 60_000],
    ] {
        fs::write(&path, &data).expect("edit");
        assert!(discard(&target, &change).is_err());
        assert!(stage(&target, std::slice::from_ref(&change)).is_err());
        assert_eq!(fs::read(&path).expect("file preserved"), data);
        // Without a preview it can still be staged, as long as it stays the same.
        let (seen, patch) = shown(&target, Area::Working, "shared");
        assert!(patch.is_err());
        stage(&target, &[seen]).expect("stage");
        unstage(&target, &[shown(&target, Area::Staged, "shared").0]).expect("unstage");
    }
}

#[test]
fn only_what_was_shown_is_staged() {
    let (_dir, target) = fixture();
    let path = target.root.join("shared");
    fs::write(&path, "reviewed\n").expect("edit");
    fs::write(target.root.join("new"), "reviewed\n").expect("new file");
    let files = changes(&target).expect("status").files;
    fs::write(&path, "unreviewed\n").expect("a formatter writes");
    let why = stage(&target, &files).expect_err("newer content");
    assert_eq!(
        why,
        "shared changed after it was shown. Review it again before staging it."
    );
    assert_eq!(git(&target.root, &["diff", "--cached", "--name-only"]), "");
    let files = changes(&target).expect("status").files;
    stage(&target, &files).expect("stage all");
    assert_eq!(
        rows(&target),
        [
            row(Area::Staged, 'A', "new"),
            row(Area::Staged, 'M', "shared")
        ]
    );
    let staged = changes(&target).expect("status").files;
    fs::write(&path, "third\n").expect("edit");
    git(&target.root, &["add", "shared"]);
    assert!(unstage(&target, &staged).is_err());
    unstage(&target, &changes(&target).expect("status").files).expect("unstage all");
    assert_eq!(git(&target.root, &["diff", "--cached", "--name-only"]), "");
}

/// Each change with its old path and its counts, such as `Staged R a -> b +1 -0`.
fn described(changes: &Changes) -> Vec<String> {
    let files = changes.files.iter().map(|file| {
        let from = file.from.as_ref();
        let from = from.map_or(String::new(), |from| format!("{} -> ", from.display()));
        let lines = file
            .lines
            .map_or("binary".into(), |Lines { added, removed }| {
                format!("+{added} -{removed}")
            });
        let path = file.path.display();
        format!("{:?} {} {from}{path} {lines}", file.area, file.kind)
    });
    files.collect()
}

#[test]
fn a_moved_file_is_one_change_before_it_is_staged_and_after_it_is_committed() {
    let (_dir, target) = fixture();
    let root = &target.root;
    let text: String = (0..20).map(|i| format!("line {i}\n")).collect();
    fs::write(root.join("long"), &text).expect("file");
    fs::write(root.join("run"), "#!/bin/sh\n").expect("file");
    save(root, "Two files");
    let rename = |from: &str, to: &str| fs::rename(root.join(from), root.join(to)).expect("move");
    let list = || described(&changes(&target).expect("status"));
    let working = || {
        list()
            .into_iter()
            .filter(|line| !line.starts_with("Committed"))
            .collect::<Vec<_>>()
    };

    rename("shared", "moved");
    assert_eq!(working(), ["Working R shared -> moved +0 -0"]);
    let (moved, patch) = shown(&target, Area::Working, "moved");
    assert_eq!(patch, Ok(String::new()));
    discard(&target, &moved).expect("move back");
    assert!(root.join("shared").exists() && !root.join("moved").exists());
    // What came back stops an old click.
    rename("shared", "moved");
    fs::write(root.join("shared"), "start\n").expect("written again");
    assert!(stage(&target, std::slice::from_ref(&moved)).is_err());
    fs::remove_file(root.join("shared")).expect("gone again");
    stage(&target, &[shown(&target, Area::Working, "moved").0]).expect("stage both");
    assert_eq!(working(), ["Staged R shared -> moved +0 -0"]);
    unstage(&target, &[shown(&target, Area::Staged, "moved").0]).expect("unstage both");
    assert_eq!(working(), ["Working R shared -> moved +0 -0"]);

    // Git finds one that was edited as well, once it is staged.
    rename("long", "longer");
    fs::write(root.join("longer"), format!("{text}one more\n")).expect("edit");
    git(root, &["add", "-A"]);
    let both = ["R long -> longer +1 -0", "R shared -> moved +0 -0"];
    assert_eq!(working(), both.map(|line| format!("Staged {line}")));
    let (_, patch) = shown(&target, Area::Staged, "longer");
    let patch = patch.expect("only what was edited");
    assert!(patch.contains("+one more\n") && !patch.contains("-line 1\n"));
    commit(&target, "Move").expect("commit");
    git(root, &["rm", "--quiet", "run"]);
    commit(&target, "Remove").expect("commit");
    assert_eq!(
        list(),
        ["A longer +21 -0", "R shared -> moved +0 -0"].map(|line| format!("Committed {line}"))
    );
    // One with other permissions is more than a move.
    git(root, &["reset", "--quiet", "--hard", "HEAD~2"]);
    fs::remove_file(root.join("run")).expect("remove");
    script(&root.join("start"), "#!/bin/sh\n");
    assert_eq!(working(), ["Working D run +0 -1", "Working ? start +1 -0"]);
}

#[test]
fn looking_at_some_files_again_finds_what_looking_at_all_does() {
    let (_dir, target) = fixture();
    let root = &target.root;
    fs::write(root.join("bin"), b"a\0b").expect("binary");
    fs::write(root.join("文"), "a\nb").expect("file");
    fs::write(root.join("old"), "one\ntwo\nthree\nfour\n").expect("file");
    save(root, "Files");
    fs::write(root.join("bin"), b"a\0c").expect("binary");
    fs::write(root.join("文"), "b\nc\nd").expect("edit");
    fs::rename(root.join("old"), root.join("new")).expect("move");
    fs::write(root.join("new"), "one\ntwo\nthree\nfour\nfive\n").expect("edit");
    let mut list = changes(&target).expect("status");
    assert_eq!(
        described(&list)[..4],
        [
            "Working M bin binary",
            "Working ? new +5 -0",
            "Working D old +0 -4",
            "Working M 文 +3 -2",
        ]
    );
    let check = |list: &mut Changes, act: &dyn Fn(&[Change]) -> Result<(), String>, i: usize| {
        let files = [list.files[i].clone()];
        act(&files).expect("change");
        *list = recheck(&target, list, &files).expect("some");
        assert_eq!(*list, changes(&target).expect("all"));
    };
    let add = |files: &[Change]| stage(&target, files);
    let remove = |files: &[Change]| unstage(&target, files);
    check(&mut list, &add, 0);
    check(&mut list, &add, 1);
    check(&mut list, &add, 0);
    assert_eq!(
        described(&list)[..3],
        [
            "Working M 文 +3 -2",
            "Staged M bin binary",
            "Staged R old -> new +1 -0",
        ]
    );
    check(&mut list, &remove, 1);
    check(&mut list, &|files| discard(&target, &files[0]), 0);
    super::commit(&target, "Move", &list, &Stop::default()).expect("as listed");
    // A commit from elsewhere is more than these files.
    let before = changes(&target).expect("status");
    fs::write(root.join("bin"), "text").expect("edit");
    save(root, "Elsewhere");
    let after = recheck(&target, &before, &before.files[..1]).expect("some");
    assert_eq!(after, changes(&target).expect("all"));
}

#[test]
fn a_long_list_is_staged_in_parts() {
    let (_dir, target) = fixture();
    let folder = target.root.join("generated".repeat(20));
    fs::create_dir(&folder).expect("folder");
    for i in 0..800 {
        fs::write(folder.join(i.to_string()), "").expect("generated file");
    }
    let files = changes(&target).expect("status").files;
    stage(&target, &files).expect("stage all");
    let staged = changes(&target).expect("status").files;
    assert_eq!(staged.len(), 800);
    assert!(staged.iter().all(|file| file.area == Area::Staged));
}

#[test]
fn a_commit_requires_the_reviewed_branch_even_at_the_same_head() {
    let (_dir, target) = fixture();
    let root = &target.root;
    fs::write(root.join("shared"), "reviewed\n").expect("edit");
    git(root, &["add", "shared"]);
    let reviewed = changes(&target).expect("review");
    let branch = reviewed.branch.as_deref().expect("branch");
    git(root, &["switch", "-c", "other"]);
    assert!(super::commit(&target, "Reviewed", &reviewed, &Stop::default()).is_err());
    for name in [branch, "other"] {
        assert_eq!(git(root, &["rev-parse", name]), reviewed.head);
    }
    git(root, &["switch", branch]);
    super::commit(&target, "Reviewed", &reviewed, &Stop::default()).expect("original branch");
    assert_eq!(git(root, &["log", "-1", "--format=%s"]), "Reviewed");
}

#[test]
fn a_commit_takes_only_what_was_listed() {
    let (_dir, target) = fixture();
    let root = &target.root;
    fs::write(root.join("shared"), "reviewed\n").expect("edit");
    git(root, &["add", "shared"]);
    let reviewed = changes(&target).expect("review");
    let commit = |reviewed| super::commit(&target, "Reviewed", reviewed, &Stop::default());
    fs::write(root.join("new"), "unreviewed\n").expect("new file");
    git(root, &["add", "new"]);
    let why = "What is staged changed after it was shown. Review it, then commit.";
    assert_eq!(commit(&reviewed), Err(why.into()));
    git(root, &["rm", "--cached", "--quiet", "new"]);
    fs::write(root.join("shared"), "unreviewed\n").expect("edit");
    git(root, &["add", "shared"]);
    assert_eq!(commit(&reviewed), Err(why.into()));
    fs::write(root.join("shared"), "reviewed\n").expect("edit");
    git(root, &["add", "shared"]);
    commit(&reviewed).expect("commit");
    assert_eq!(
        git(root, &["show", "--format=", "--name-only", "HEAD"]),
        "shared"
    );
}

#[test]
fn a_conflict_can_be_read_and_is_not_staged_with_its_markers() {
    let (dir, target) = fixture();
    let root = &target.root;
    let source = dir.path().join("source");
    fs::write(root.join("gone"), "kept by nobody\n").expect("file");
    save(root, "add");
    git(&source, &["merge", "--quiet", "globe/task"]);
    fs::write(root.join("shared"), "thread\n").expect("edit");
    fs::write(root.join("gone"), "edited\n").expect("edit");
    save(root, "thread");
    fs::write(source.join("shared"), "base\n").expect("edit");
    fs::remove_file(source.join("gone")).expect("delete");
    save(&source, "base");
    let merge = ["merge", "main"].map(OsStr::new);
    assert!(super::git(root, &merge).is_err());
    fs::write(root.join("another"), "").expect("new file");

    let listed = rows(&target);
    assert_eq!(listed[0], row(Area::Working, 'U', "gone"));
    assert_eq!(listed[1], row(Area::Working, 'U', "shared"));
    let (deleted, why) = shown(&target, Area::Working, "gone");
    assert!(
        why.expect_err("no text")
            .starts_with("One side deleted this file")
    );
    let (conflict, patch) = shown(&target, Area::Working, "shared");
    let patch = patch.expect("the file with its markers");
    assert!(patch.contains("+<<<<<<< HEAD\n thread\n+=======\n+base\n+>>>>>>> main\n"));
    assert!(discard(&target, &conflict).is_err());
    let why = stage(&target, &[conflict]).expect_err("markers");
    assert!(
        why.starts_with("shared still has conflict markers."),
        "{why}"
    );
    stage(&target, &[deleted]).expect("keep it");
    let why = commit(&target, "Merge").expect_err("in conflict");
    assert!(why.starts_with("Still in conflict: shared."), "{why}");
    fs::write(root.join("shared"), "both\n").expect("resolve");
    stage(&target, &[shown(&target, Area::Working, "shared").0]).expect("stage");
    commit(&target, "Merge").expect("commit");
    assert_eq!(git(root, &["show", "HEAD:shared"]), "both");
}

#[test]
fn leftover_conflict_markers_are_reported_wherever_they_got_to() {
    let (_dir, target) = fixture();
    let root = &target.root;
    let markers = "<<<<<<< HEAD\none\n=======\ntwo\n>>>>>>> main\n";
    fs::write(root.join("shared"), markers).expect("edit");
    fs::write(root.join("title"), "Title\n=======\n").expect("no conflict");
    git(root, &["add", "-A"]);
    let found = || changes(&target).expect("status").markers;
    assert_eq!(found(), [(Area::Staged, "shared".into())]);
    git(root, &["commit", "-m", "Oops"]);
    assert_eq!(found(), [(Area::Committed, "shared".into())]);
    fs::write(root.join("shared"), "both\n").expect("resolve");
    git(root, &["add", "-A"]);
    // The commit still has them, and what is staged removes them.
    assert_eq!(found(), [(Area::Committed, "shared".into())]);
    git(root, &["commit", "-m", "Resolve"]);
    assert_eq!(found(), []);
}

/// What the page says the thread committed.
fn committed(target: &Target) -> (Vec<String>, usize, bool) {
    let shown = changes(target).expect("changes");
    let files = shown.files.iter().filter(|f| f.area == Area::Committed);
    let files = files.map(|f| f.path.display().to_string()).collect();
    (files, shown.commits, shown.merged)
}

#[test]
fn work_taken_in_from_the_base_is_not_the_threads() {
    let work = |names: &[&str], commits, merged| {
        let names = names.iter().map(|&name| name.to_owned());
        (names.collect::<Vec<_>>(), commits, merged)
    };
    for update in [
        &["merge", "--no-edit", "main"][..],
        &["rebase", "main"],
        // The usual way when the local base is behind the one on GitHub.
        &["merge", "--no-edit", "origin/main"],
    ] {
        let (dir, target) = fixture();
        let source = dir.path().join("source");
        fs::write(target.root.join("mine"), "").expect("file");
        save(&target.root, "mine");
        for name in ["theirs", "also-theirs"] {
            fs::write(source.join(name), "").expect("file");
            save(&source, name);
        }
        if update.contains(&"origin/main") {
            let main = git(&source, &["rev-parse", "main"]);
            git(&source, &["update-ref", "refs/remotes/origin/main", &main]);
            git(&source, &["reset", "--hard", "HEAD~2"]);
        }
        assert_eq!(committed(&target), work(&["mine"], 1, false), "{update:?}");
        git(&target.root, update);
        let merges = usize::from(update[0] == "merge");
        assert_eq!(committed(&target), work(&["mine"], 1 + merges, false));
        // Merged, the thread still shows what it did. After that, only what is new.
        git(&source, &["merge", "--quiet", "globe/task"]);
        assert_eq!(committed(&target), work(&["mine"], 1 + merges, true));
        fs::write(target.root.join("next"), "").expect("file");
        save(&target.root, "next");
        assert_eq!(committed(&target), work(&["next"], 1, false));
    }
}

#[test]
fn a_thread_that_only_caught_up_with_its_base_has_done_nothing() {
    for update in [
        &["merge", "main"][..],
        &["rebase", "main"],
        &["reset", "--hard", "main"],
    ] {
        let (dir, target) = fixture();
        let source = dir.path().join("source");
        fs::write(source.join("theirs"), "").expect("file");
        save(&source, "theirs");
        git(&target.root, update);
        assert_eq!(committed(&target), (Vec::new(), 0, false), "{update:?}");
    }
}

#[test]
fn an_amended_start_shows_the_commit_that_would_land() {
    let (_dir, target) = fixture();
    fs::write(target.root.join("mine"), "").expect("file");
    git(&target.root, &["add", "-A"]);
    git(&target.root, &["commit", "--amend", "-m", "amended"]);
    assert_eq!(committed(&target), (vec!["mine".into()], 1, false));
}

#[test]
fn a_stopped_commit_or_push_says_what_became_of_it() {
    let (dir, target) = fixture();
    let started = dir.path().join("started");
    let script = format!("touch '{}'\nsleep 60\n", started.display());
    let stopped = |run: &(dyn Fn(&Stop) -> Result<(), String> + Sync)| {
        let _ = fs::remove_file(&started);
        let stop = Stop::default();
        std::thread::scope(|s| {
            let running = s.spawn(|| run(&stop));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !started.exists() {
                assert!(std::time::Instant::now() < deadline, "the hook never ran");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            stop.now();
            running.join().expect("thread")
        })
    };
    let head = ready_to_push(dir.path(), &target);
    fs::write(target.root.join("shared"), "more\n").expect("edit");
    git(&target.root, &["add", "-A"]);
    let reviewed = changes(&target).expect("review");
    hook(dir.path(), &target, "pre-commit", &script);
    hook(dir.path(), &target, "pre-push", &script);
    assert_eq!(
        stopped(&|stop| super::commit(&target, "Try", &reviewed, stop)),
        Err("Stopped. Nothing was committed.".into())
    );
    assert_eq!(git(&target.root, &["rev-parse", "HEAD"]), head);
    let why = stopped(&|stop| super::push(&target, &reviewed, stop)).expect_err("stopped");
    assert!(why.starts_with("Stopped."), "{why}");
    fs::remove_file(dir.path().join("hooks/pre-commit")).expect("no hook");
    super::commit(&target, "Again", &reviewed, &Stop::default()).expect("nothing is locked");
}

#[test]
fn push_requires_the_single_reviewed_destination() {
    let (dir, target) = fixture();
    let head = ready_to_push(dir.path(), &target);
    let root = &target.root;
    let reviewed = changes(&target).expect("review");
    assert!(!format!("{reviewed:?}").contains("origin.git"));
    let original = dir.path().join("origin.git");
    let other = dir.path().join("other.git");
    git(dir.path(), &["init", "--bare", "other.git"]);
    let refused = |work: &Changes| {
        let why = push(&target, work).expect_err("destination not reviewed");
        assert!(!why.contains("other.git") && !why.contains("origin.git"));
        for remote in [&original, &other] {
            assert_eq!(git(remote, &["for-each-ref"]), "");
        }
    };
    let set = |url: &Path| {
        git(
            root,
            &["config", "remote.origin.pushurl", url.to_str().unwrap()],
        );
    };
    set(&other);
    refused(&reviewed);
    set(&original);
    git(
        root,
        &[
            "config",
            "--add",
            "remote.origin.pushurl",
            other.to_str().unwrap(),
        ],
    );
    refused(&reviewed);
    let multiple = changes(&target).expect("several push URLs");
    assert!(!multiple.has_origin);
    refused(&multiple);
    git(root, &["config", "--unset-all", "remote.origin.pushurl"]);
    push(&target, &reviewed).expect("original destination");
    assert_eq!(
        git(&original, &["rev-parse", "refs/heads/globe/task"]),
        head
    );
    assert_eq!(git(&other, &["for-each-ref"]), "");
}

#[test]
fn push_only_the_thread_branch_and_reject_non_fast_forward_updates() {
    let (dir, target) = fixture();
    let root = &target.root;
    assert!(!changes(&target).expect("status").has_origin);
    assert!(push(&target, &changes(&target).expect("review")).is_err());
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
    let before = changes(&target).expect("review");
    fs::write(root.join("shared"), "published\n").expect("edit");
    save(root, "first");
    assert!(push(&target, &before).is_err());
    let reviewed = changes(&target).expect("review");
    git(root, &["switch", "-c", "elsewhere"]);
    assert!(push(&target, &reviewed).is_err());
    git(root, &["switch", "globe/task"]);
    assert_eq!(git(&remote, &["for-each-ref"]), "");
    push(&target, &reviewed).expect("push to local bare repo");
    assert_eq!(
        git(&remote, &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/globe/task"
    );
    git(root, &["commit", "--amend", "-m", "divergent"]);
    assert_eq!(
        push(&target, &changes(&target).expect("review")).expect_err("divergent"),
        "Push rejected: origin/globe/task has commits this branch doesn’t.\n\
         Open this thread’s Terminal, run git pull --rebase origin globe/task, then push again."
    );
    assert_eq!(
        git(&remote, &["log", "-1", "--format=%s", "globe/task"]),
        "first"
    );
}

/// Points the thread's checkout at hooks of its own.
fn hook(dir: &Path, target: &Target, name: &str, script: &str) {
    let hooks = dir.join("hooks");
    fs::create_dir_all(&hooks).expect("hooks folder");
    globe_testing::script(&hooks.join(name), &format!("#!/bin/sh\n{script}"));
    let hooks = hooks.to_str().expect("path");
    git(&target.root, &["config", "core.hooksPath", hooks]);
}

/// A thread with one commit to push to a bare origin.
fn ready_to_push(dir: &Path, target: &Target) -> String {
    git(dir, &["init", "--bare", "origin.git"]);
    let remote = dir.join("origin.git");
    let remote = remote.to_str().expect("path");
    git(&target.root, &["remote", "add", "origin", remote]);
    fs::write(target.root.join("shared"), "published\n").expect("edit");
    git(&target.root, &["commit", "-am", "work"]);
    git(&target.root, &["rev-parse", "HEAD"])
}

#[test]
fn a_taken_branch_name_is_named() {
    let (dir, target) = fixture();
    git(&target.project, &["branch", "taken"]);
    assert_eq!(
        create(
            &target.project,
            &dir.path().join("second"),
            "taken",
            None,
            &Stop::default()
        )
        .expect_err("taken"),
        "fatal: a branch named 'taken' already exists"
    );
}

#[test]
fn a_commit_hook_shows_the_end_of_what_it_printed() {
    let (dir, target) = fixture();
    hook(
        dir.path(),
        &target,
        "pre-commit",
        "echo 'Running lint...'\n\
         i=0; while [ $i -lt 500 ]; do echo \"checked file $i\"; i=$((i+1)); done\n\
         printf '\\033[31mretry.py:3: unused import\\033[0m\\n\\t1 error\\007\\n' >&2\n\
         exit 1\n",
    );
    fs::write(target.root.join("shared"), "changed\n").expect("edit");
    git(&target.root, &["add", "shared"]);
    let reason = commit(&target, "Try").expect_err("hook refused");
    assert!(
        reason.ends_with("checked file 499\nretry.py:3: unused import\n    1 error"),
        "{reason}"
    );
    assert!(reason.starts_with("…\n"), "{reason}");
    assert!(reason.lines().count() <= 41, "{reason}");
}

#[test]
fn an_empty_commit_says_nothing_is_staged() {
    let (_dir, target) = fixture();
    fs::write(target.root.join("shared"), "not staged\n").expect("edit");
    assert_eq!(
        commit(&target, "Empty").expect_err("nothing staged"),
        "Nothing is staged. Stage a file, then commit."
    );
}

#[test]
fn a_hook_on_the_remote_is_not_reported_as_missing_commits() {
    let (dir, target) = fixture();
    ready_to_push(dir.path(), &target);
    globe_testing::script(
        &dir.path().join("origin.git/hooks/pre-receive"),
        "#!/bin/sh\necho 'This branch is protected.'\n\
         echo 'Rules: https://user:hunter2@example.invalid/rules'\nexit 1\n",
    );
    assert_eq!(
        push(&target, &changes(&target).expect("review")).expect_err("remote refused"),
        "remote: This branch is protected.\n\
         remote: Rules: (URL hidden)\n\
         The remote refused the push: pre-receive hook declined."
    );
}

#[test]
fn a_push_hook_shows_its_output_but_no_url() {
    let (dir, target) = fixture();
    ready_to_push(dir.path(), &target);
    hook(
        dir.path(),
        &target,
        "pre-push",
        "echo 'Running tests...'\necho 'to https://user:hunter2@example.invalid/x'\n\
         echo '2 tests failed' >&2\nexit 1\n",
    );
    assert_eq!(
        push(&target, &changes(&target).expect("review")).expect_err("hook refused"),
        "Running tests...\nto (URL hidden)\n2 tests failed"
    );
}

#[test]
fn a_refused_sign_in_says_to_check_credentials() {
    let (dir, target) = fixture();
    ready_to_push(dir.path(), &target);
    let ssh = dir.path().join("refuse");
    globe_testing::script(
        &ssh,
        "#!/bin/sh\necho 'git@example.invalid: Permission denied (publickey).' >&2\nexit 255\n",
    );
    let url = format!("ext::{}", ssh.display());
    git(&target.root, &["remote", "set-url", "origin", &url]);
    git(&target.root, &["config", "protocol.ext.allow", "always"]);
    assert_eq!(
        push(&target, &changes(&target).expect("review")).expect_err("sign-in refused"),
        "git@example.invalid: Permission denied (publickey).\n\
         Git couldn’t sign in to origin. Check your credentials, then push again."
    );
}

#[test]
fn an_unreachable_origin_keeps_the_reason_and_hides_the_password() {
    let (dir, target) = fixture();
    ready_to_push(dir.path(), &target);
    let url = "https://user:hunter2@127.0.0.1:1/x.git";
    git(&target.root, &["remote", "set-url", "origin", url]);
    let reason =
        push(&target, &changes(&target).expect("review")).expect_err("nothing listens on port 1");
    assert!(reason.contains("127.0.0.1 port 1"), "{reason}");
    assert!(
        reason.ends_with("Git couldn’t reach origin. Check its URL, your access and your network, then push again."),
        "{reason}"
    );
    assert!(
        !reason.contains("://") && !reason.contains("hunter2"),
        "{reason}"
    );
}

#[test]
fn background_work_from_a_commit_hook_outlives_the_commit() {
    use std::{
        thread::sleep,
        time::{Duration, Instant},
    };
    let (dir, target) = fixture();
    let hooks = dir.path().join("hooks");
    let [go, done] = ["go", "done"].map(|name| dir.path().join(name));
    fs::create_dir(&hooks).expect("hooks folder");
    let hook = hooks.join("post-commit");
    // It works until the test says so, or until the test has gone.
    let script = format!(
        "#!/bin/sh\n(while [ -d '{}' ] && [ ! -e '{}' ]; do sleep 0.05; done; touch '{}') &\n",
        dir.path().display(),
        go.display(),
        done.display()
    );
    globe_testing::script(&hook, &script);
    let hooks = hooks.to_str().expect("path");
    git(&target.root, &["config", "core.hooksPath", hooks]);
    fs::write(target.root.join("shared"), "changed\n").expect("edit");
    git(&target.root, &["add", "shared"]);
    commit(&target, "Run the hook").expect("commit");
    assert!(!done.exists());
    fs::write(go, "").expect("let the hook finish");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done.exists() && Instant::now() < deadline {
        sleep(Duration::from_millis(20));
    }
    assert!(done.exists());
}

#[test]
fn a_push_uses_the_repositorys_own_ssh_command() {
    let (dir, target) = fixture();
    let ran = dir.path().join("ran");
    let connect = |name: &str| {
        let ssh = dir.path().join(name);
        script(
            &ssh,
            &format!("#!/bin/sh\necho \"$@\" > '{}'\nexit 1\n", ran.display()),
        );
        let command = format!("'{}' -i work-key", ssh.display());
        git(&target.project, &["config", "core.sshCommand", &command]);
        let url = "ssh://git@example.invalid/project.git";
        git(&target.project, &["config", "remote.origin.url", url]);
        let reviewed = changes(&target).expect("review");
        push(&target, &reviewed).expect_err("nobody answers");
        fs::read_to_string(&ran).expect("the command of the repository ran")
    };
    assert!(connect("ssh").starts_with("-i work-key -o BatchMode=yes"));
    // Only SSH itself is sure to take the option.
    let other = connect("work-ssh");
    assert!(other.starts_with("-i work-key") && !other.contains("BatchMode"));
}
