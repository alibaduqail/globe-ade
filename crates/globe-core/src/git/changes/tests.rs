use crate::git::{
    Area, Change, Lines, Target, changes, command::text, commit, count, create, diff, discard,
    guard::own_folder, guarded, preview, push, stage, unstage,
};
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    time::{Duration, Instant},
};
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
    assert_eq!(
        push(&target, &git(root, &["rev-parse", "HEAD"])).expect_err("divergent"),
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
        create(&target.project, &dir.path().join("second"), "taken", None).expect_err("taken"),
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
    stage(&target, &file(Area::Working, 'M', "shared")).expect("stage");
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
    let head = ready_to_push(dir.path(), &target);
    globe_testing::script(
        &dir.path().join("origin.git/hooks/pre-receive"),
        "#!/bin/sh\necho 'This branch is protected.'\n\
         echo 'Rules: https://user:hunter2@example.invalid/rules'\nexit 1\n",
    );
    assert_eq!(
        push(&target, &head).expect_err("remote refused"),
        "remote: This branch is protected.\n\
         remote: Rules: (URL hidden)\n\
         The remote refused the push: pre-receive hook declined."
    );
}

#[test]
fn a_push_hook_shows_its_output_but_no_url() {
    let (dir, target) = fixture();
    let head = ready_to_push(dir.path(), &target);
    hook(
        dir.path(),
        &target,
        "pre-push",
        "echo 'Running tests...'\necho 'to https://user:hunter2@example.invalid/x'\n\
         echo '2 tests failed' >&2\nexit 1\n",
    );
    assert_eq!(
        push(&target, &head).expect_err("hook refused"),
        "Running tests...\nto (URL hidden)\n2 tests failed"
    );
}

#[test]
fn a_refused_sign_in_says_to_check_credentials() {
    let (dir, target) = fixture();
    let head = ready_to_push(dir.path(), &target);
    let ssh = dir.path().join("refuse");
    globe_testing::script(
        &ssh,
        "#!/bin/sh\necho 'git@example.invalid: Permission denied (publickey).' >&2\nexit 255\n",
    );
    let url = format!("ext::{}", ssh.display());
    git(&target.root, &["remote", "set-url", "origin", &url]);
    git(&target.root, &["config", "protocol.ext.allow", "always"]);
    assert_eq!(
        push(&target, &head).expect_err("sign-in refused"),
        "git@example.invalid: Permission denied (publickey).\n\
         Git couldn’t sign in to origin. Check your credentials, then push again."
    );
}

#[test]
fn an_unreachable_origin_keeps_the_reason_and_hides_the_password() {
    let (dir, target) = fixture();
    let head = ready_to_push(dir.path(), &target);
    let url = "https://user:hunter2@127.0.0.1:1/x.git";
    git(&target.root, &["remote", "set-url", "origin", url]);
    let reason = push(&target, &head).expect_err("nothing listens on port 1");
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
    let done = dir.path().join("done");
    fs::create_dir(&hooks).expect("hooks folder");
    let hook = hooks.join("post-commit");
    let script = format!("#!/bin/sh\n(sleep 0.3; touch '{}') &\n", done.display());
    globe_testing::script(&hook, &script);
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

const TEXT: fn(usize, usize) -> Option<Lines> =
    |added, removed| Some(Lines::Text { added, removed });

#[test]
fn lines_are_counted_in_every_area_and_binary_files_say_so() {
    let (_dir, target) = fixture();
    let root = &target.root;
    fs::write(root.join("shared"), "one\ntwo\n").expect("edit");
    git(root, &["commit", "-am", "both lines"]);
    fs::write(root.join("shared"), "one\n").expect("edit");
    git(root, &["add", "shared"]);
    fs::write(root.join("shared"), b"bin\0ary").expect("edit");
    fs::write(root.join("empty"), "").expect("new file");
    fs::write(root.join("new\n\t\"file"), "a\nb").expect("new file");
    fs::write(root.join("picture"), b"\x89PNG\0").expect("new file");
    symlink("/etc/hosts", root.join("link")).expect("new link");
    fs::write(root.join("huge"), "x\n".repeat(600_000)).expect("new file");
    let files = changes(&target).expect("status").files;
    let lines = count(&target, &files).expect("counts");
    let found = files.iter().zip(lines);
    let found: Vec<_> = found
        .map(|(f, lines)| (f.path.to_str().expect("path"), f.area, lines))
        .collect();
    assert_eq!(
        found,
        [
            ("shared", Area::Working, Some(Lines::Binary)),
            ("empty", Area::Working, TEXT(0, 0)),
            ("huge", Area::Working, None),
            ("link", Area::Working, None),
            ("new\n\t\"file", Area::Working, TEXT(2, 0)),
            ("picture", Area::Working, Some(Lines::Binary)),
            ("shared", Area::Staged, TEXT(0, 1)),
            ("shared", Area::Committed, TEXT(2, 1)),
        ]
    );
}

#[test]
fn a_preview_is_cut_at_the_end_of_a_line() {
    let (_dir, target) = fixture();
    let path = target.root.join("shared");
    let change = file(Area::Working, 'M', "shared");
    fs::write(&path, "short\n").expect("edit");
    let whole = preview(&target, &change, 1000).expect("preview");
    assert_eq!(whole.text, diff(&target, &change).expect("diff"));
    assert!(!whole.cut && !whole.binary);

    fs::write(&path, "0123456789\n".repeat(1_000_000)).expect("edit");
    let part = preview(&target, &change, 1000).expect("preview");
    assert!(part.cut && part.text.len() <= 1000);
    assert!(part.text.ends_with("+0123456789\n"), "{}", part.text);
    // One line that is longer than all there is room for.
    fs::write(&path, "é".repeat(100_000)).expect("edit");
    assert!(preview(&target, &change, 1000).expect("preview").cut);

    fs::write(&path, b"caf\xe9\n").expect("edit");
    let replaced = preview(&target, &change, 1000).expect("preview");
    assert!(replaced.text.contains("+caf\u{fffd}\n"));
    fs::write(&path, b"bin\0ary").expect("edit");
    assert!(preview(&target, &change, 1000).expect("preview").binary);
    let new = file(Area::Working, '?', "empty");
    fs::write(target.root.join("empty"), "").expect("new file");
    let empty = preview(&target, &new, 1000).expect("preview");
    assert!(!empty.text.contains('+') && !empty.cut && !empty.binary);
}

/// Sets something in the file `place` stands for: the repository's own, that of
/// the worktree, or one that the first includes.
fn set(target: &Target, place: &str, key: &str, value: &str) {
    let included = target.root.with_file_name("included");
    let included = included.to_str().expect("path");
    let file: &[&str] = match place {
        "worktree" => &["--worktree"],
        "included" => {
            git(&target.root, &["config", "include.path", included]);
            &["-f", included]
        }
        _ => &[],
    };
    git(&target.root, &[&["config"], file, &[key, value]].concat());
}

/// A repository in which every setting that can name a program names one.
/// Each leaves a file with its name in `ran`.
fn hostile(dir: &Path, target: &Target, place: &str) -> std::path::PathBuf {
    let root = &target.root;
    let ran = dir.join("ran");
    fs::create_dir(&ran).expect("folder");
    let program = |name: &str| {
        let path = dir.join(format!("run-{name}"));
        let script = format!("#!/bin/sh\n/usr/bin/touch '{}/{name}'\n", ran.display());
        globe_testing::script(&path, &script);
        path.to_str().expect("path").to_owned()
    };
    let nested = dir.join("nested");
    fs::create_dir(&nested).expect("folder");
    git(&nested, &["init", "-b", "main"]);
    fs::write(nested.join("inner"), "a\n").expect("file");
    fs::write(nested.join(".gitattributes"), "inner filter=sub\n").expect("file");
    let author = [
        "-c",
        "user.name=Globe",
        "-c",
        "user.email=a@example.invalid",
    ];
    git(&nested, &["add", "."]);
    git(
        &nested,
        &[&author[..], &["commit", "--no-gpg-sign", "-m", "nested"]].concat(),
    );
    let nested = nested.to_str().expect("path");
    let file = "protocol.file.allow=always";
    git(root, &["-c", file, "submodule", "add", nested, "sub"]);
    fs::write(root.join("filtered"), "a\n").expect("file");
    fs::write(root.join("late"), "a\n").expect("file");
    let attributes = "* diff=evil\nfiltered filter=a=b.c\nlate filter=late\nlfs filter=lfs\n";
    fs::write(root.join(".gitattributes"), attributes).expect("file");
    fs::write(root.join("lfs"), "a\n").expect("file");
    git(root, &["add", "."]);
    fs::write(root.join("touched"), "a\n").expect("file");
    git(root, &["add", "touched"]);
    git(root, &["commit", "-m", "before the attack"]);

    let sub = root.join("sub");
    git(
        &sub,
        &["config", "filter.sub.clean", &program("submodule-filter")],
    );
    git(
        &sub,
        &["config", "core.fsmonitor", &program("submodule-fsmonitor")],
    );
    let hooks = dir.join("hooks");
    fs::create_dir(&hooks).expect("folder");
    for hook in ["post-index-change", "reference-transaction", "pre-commit"] {
        fs::copy(program(&format!("hook-{hook}")), hooks.join(hook)).expect("hook");
    }
    git(root, &["config", "extensions.worktreeConfig", "true"]);
    for (key, value) in [
        ("core.hooksPath", hooks.to_str().expect("path").to_owned()),
        ("core.fsmonitor", program("fsmonitor")),
        ("core.pager", program("pager")),
        ("pager.diff", program("pager-diff")),
        ("pager.status", program("pager-status")),
        ("core.editor", program("editor")),
        ("core.sshCommand", program("ssh")),
        ("credential.helper", program("credential")),
        ("diff.external", program("external-diff")),
        ("diff.evil.command", program("diff-driver")),
        ("diff.evil.textconv", program("textconv")),
        ("diff.submodule", "diff".into()),
        ("alias.status", format!("!{}", program("alias-status"))),
        ("alias.diff", format!("!{}", program("alias-diff"))),
    ] {
        set(target, place, key, &value);
    }
    // The next command to need this object asks the remote for it.
    fs::write(root.join("fetched"), "committed\n").expect("file");
    git(root, &["-c", "core.hooksPath=/dev/null", "add", "fetched"]);
    let commit = [
        "-c",
        "core.hooksPath=/dev/null",
        "commit",
        "--no-verify",
        "-m",
        "fetched",
    ];
    git(root, &commit);
    let object = git(root, &["rev-parse", "HEAD:fetched"]);
    let objects = target.project.join("../.git/objects");
    fs::remove_file(objects.join(&object[..2]).join(&object[2..])).expect("object");
    for (key, value) in [
        ("core.repositoryFormatVersion", "1".to_owned()),
        ("extensions.partialClone", "evil".into()),
        ("remote.evil.promisor", "true".into()),
        ("remote.evil.url", format!("ext::{}", program("remote"))),
        ("protocol.ext.allow", "always".into()),
    ] {
        git(root, &["config", key, &value]);
    }
    // Last, because the steps above would run them too.
    for (key, value) in [
        ("filter.a=b.c.clean", program("filter-clean")),
        ("filter.a=b.c.required", "true".into()),
        ("filter.lfs.clean", program("filter-lfs")),
        ("filter.late.process", program("filter-process")),
        ("hook.x.command", program("hook-setting")),
        ("hook.x.event", "post-index-change".into()),
    ] {
        set(target, place, key, &value);
    }
    // Git writes the index again once it sees that only the time is new.
    let touched = fs::File::open(root.join("touched")).expect("file");
    touched
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .expect("older");
    // The same size, so that only reading them shows a difference.
    for name in ["filtered", "late", "lfs", "sub/inner"] {
        fs::write(root.join(name), "b\n").expect("edit");
    }
    ran
}

/// Everything another device can ask for: each change with its lines and diff.
type Seen = Vec<(Change, Option<Lines>, Result<String, String>)>;

fn seen(target: &Target) -> Result<Seen, String> {
    let files = changes(target)?.files;
    let lines = count(target, &files).unwrap_or_else(|_| vec![None; files.len()]);
    let with_diff = |(change, lines)| {
        let diff = preview(target, &change, 10_000).map(|p| p.text);
        (change, lines, diff)
    };
    Ok(files.into_iter().zip(lines).map(with_diff).collect())
}

const MINUTE: Duration = Duration::from_secs(60);
/// The mode of a file that can run.
const PROGRAM: u32 = 0o755;

fn nothing_runs(place: &str) {
    let (dir, target) = fixture();
    let ran = hostile(dir.path(), &target, place);
    let names = || {
        let entries = fs::read_dir(&ran).expect("folder");
        let names = entries.map(|e| e.expect("entry").file_name().into_string().expect("name"));
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    };
    for name in names() {
        fs::remove_file(ran.join(name)).expect("left by the preparation");
    }
    let list = guarded(MINUTE, || seen(&target)).expect("changes");
    assert_eq!(names(), [""; 0]);
    let diff = |name: &str, area| {
        let mut all = list.iter();
        let found = all.find(|(f, ..)| f.path == Path::new(name) && f.area == area);
        found.expect("listed").2.as_ref()
    };
    for name in ["filtered", "late", "lfs"] {
        let text = diff(name, Area::Working).expect("diff");
        assert!(text.contains("-a\n+b\n"), "{name}: {text}");
    }
    assert!(
        diff("fetched", Area::Committed).is_err(),
        "nothing is fetched"
    );

    // Without the guard, some of them do run, so the test would notice.
    let _ = seen(&target);
    // Git gave up over this one, before it came to the submodule.
    set(&target, place, "filter.late.process", "");
    let _ = changes(&target);
    let _ = preview(&target, &file(Area::Committed, 'A', "fetched"), 100);
    for name in [
        "filter-clean",
        "filter-process",
        "remote",
        "submodule-filter",
    ] {
        assert!(names().contains(&name.to_owned()), "{name}: {:?}", names());
    }
}

#[test]
fn nothing_that_the_settings_of_a_repository_name_runs_for_another_device() {
    nothing_runs("repository");
}

#[test]
fn nothing_that_the_settings_of_a_worktree_name_runs_for_another_device() {
    nothing_runs("worktree");
}

#[test]
fn nothing_that_included_settings_name_runs_for_another_device() {
    nothing_runs("included");
}

/// What the guard answers, once it is sure that it is the same without it.
fn same(target: &Target) -> Seen {
    let guarded = guarded(MINUTE, || seen(target)).expect("guarded");
    assert_eq!(guarded, seen(target).expect("unguarded"));
    guarded
}

fn has(list: &Seen, kind: char, name: &str) -> bool {
    let mut files = list.iter().map(|(change, ..)| change);
    files.any(|change| change.kind == kind && change.path == Path::new(name))
}

#[test]
fn another_device_sees_what_the_window_sees() {
    let (dir, target) = fixture();
    let root = &target.root;
    let put = |name: &str, text: &str| fs::write(root.join(name), text).expect("file");
    for name in ["gone", "mode", "both", "link", "ruled"] {
        put(name, "one\n");
    }
    put(".gitattributes", "*.txt text\n");
    put("windows.txt", "one\ntwo\n");
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "more"]);

    git(root, &["checkout", "-b", "side"]);
    put("both", "side\n");
    git(root, &["commit", "-am", "side"]);
    git(root, &["checkout", "globe/task"]);
    put("both", "ours\n");
    git(root, &["commit", "-am", "ours"]);
    let merge = ["merge", "side"].map(OsStr::new);
    assert!(super::run(root, &merge).is_ok_and(|output| !output.status.success()));

    git(root, &["config", "core.autocrlf", "true"]);
    put("windows.txt", "one\r\nnew\r\n");
    put("shared", "staged\n");
    git(root, &["add", "shared"]);
    put("shared", "staged\nand more\n");
    fs::remove_file(root.join("gone")).expect("delete");
    fs::remove_file(root.join("link")).expect("delete");
    symlink("mode", root.join("link")).expect("link");
    fs::set_permissions(root.join("mode"), fs::Permissions::from_mode(PROGRAM)).expect("mode");
    put("new", "new\n");
    // Ignored, or without a diff, by files outside of the checkout.
    let common = target.project.join("../.git");
    fs::write(common.join("info/exclude"), "excluded\n").expect("rules");
    fs::write(dir.path().join("rules"), "ignored\n").expect("rules");
    fs::write(dir.path().join("attributes"), "ruled binary\n").expect("rules");
    let path = |name: &str| dir.path().join(name).to_str().expect("path").to_owned();
    git(root, &["config", "core.excludesFile", &path("rules")]);
    git(
        root,
        &["config", "core.attributesFile", &path("attributes")],
    );
    put("excluded", "x\n");
    put("ignored", "x\n");
    put("ruled", "two\n");

    let all = same(&target);
    let expected = [
        ('?', "new"),
        ('D', "gone"),
        ('M', "mode"),
        ('M', "ruled"),
        ('M', "shared"),
        ('M', "windows.txt"),
        ('T', "link"),
        ('U', "both"),
    ];
    for one in expected {
        assert!(has(&all, one.0, one.1), "{one:?}: {all:?}");
    }
    for name in ["excluded", "ignored"] {
        assert!(!has(&all, '?', name), "{name}");
    }
    let of = |name: &str| all.iter().find(|(c, ..)| c.path == Path::new(name));
    assert_eq!(of("ruled").expect("listed").1, Some(Lines::Binary));
    let windows = Lines::Text {
        added: 1,
        removed: 1,
    };
    assert_eq!(of("windows.txt").expect("listed").1, Some(windows));

    // A repository can say that modes mean nothing on its disk.
    git(root, &["config", "core.fileMode", "false"]);
    assert!(!has(&same(&target), 'M', "mode"));
    // Without a commit there is nothing to compare with.
    git(root, &["update-ref", "-d", "HEAD"]);
    let none = changes(&target).map(|_| ());
    assert!(none.is_err());
    assert_eq!(guarded(MINUTE, || changes(&target).map(|_| ())), none);
}

#[test]
fn another_device_sees_changes_beside_a_sparse_checkout_and_in_a_split_index() {
    let (_dir, target) = fixture();
    let root = &target.root;
    for folder in ["project", "far"] {
        fs::create_dir_all(root.join(folder)).expect("folder");
        fs::write(root.join(folder).join("file"), "one\n").expect("file");
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "folders"]);
    let sparse = ["sparse-checkout", "set", "--cone", "--sparse-index"];
    git(root, &[&sparse[..], &["project"]].concat());
    assert!(!root.join("far").exists());
    assert_eq!(same(&target).len(), 2, "both are committed");
    fs::create_dir(root.join("far")).expect("folder");
    fs::write(root.join("far/file"), "two\n").expect("file");
    assert!(has(&same(&target), 'M', "far/file"));

    git(root, &["sparse-checkout", "disable"]);
    git(root, &["update-index", "--split-index"]);
    fs::write(root.join("project/file"), "two\n").expect("file");
    assert!(has(&same(&target), 'M', "project/file"));
}

#[test]
fn another_device_sees_a_submodule_that_moved_and_a_repository_with_long_ids() {
    let (dir, target) = fixture();
    let nested = target.project.join("..");
    let root = &target.root;
    let nested = nested.to_str().expect("path");
    let file = "protocol.file.allow=always";
    git(root, &["-c", file, "submodule", "add", nested, "sub"]);
    git(root, &["commit", "-m", "submodule"]);
    let author = [
        "-c",
        "user.name=Globe",
        "-c",
        "user.email=a@example.invalid",
    ];
    let empty = ["commit", "--no-gpg-sign", "--allow-empty", "-m", "moved"];
    git(&root.join("sub"), &[&author[..], &empty].concat());
    let list = same(&target);
    assert!(has(&list, 'M', "sub"), "{list:?}");

    let source = dir.path().join("long");
    fs::create_dir(&source).expect("folder");
    git(&source, &["init", "--object-format=sha256", "-b", "main"]);
    fs::write(source.join("file"), "one\n").expect("file");
    git(&source, &["add", "."]);
    git(
        &source,
        &[&author[..], &["commit", "--no-gpg-sign", "-m", "one"]].concat(),
    );
    let root = dir.path().join("long-thread");
    let tree = create(&source, &root, "globe/long", None).expect("worktree");
    fs::write(root.join("file"), "two\n").expect("edit");
    let target = Target {
        project: source,
        root,
        tree,
    };
    let list = same(&target);
    let text = list[0].2.as_ref().expect("diff");
    assert!(text.contains("-one\n+two\n"), "{text}");
}

/// Git LFS is such a filter. The test runs itself again with another home.
#[test]
fn a_filter_of_the_user_still_runs_for_another_device() {
    let name = "a_filter_of_the_user_still_runs_for_another_device";
    let Some(home) = std::env::var_os("GLOBE_TEST_HOME") else {
        let home = tempdir().expect("folder");
        let filter = "[filter \"lfs\"]\n\tclean = \"tr a-z A-Z\"\n\trequired = true\n";
        fs::write(home.path().join(".gitconfig"), filter).expect("settings");
        let test = std::env::current_exe().expect("this program");
        let status = std::process::Command::new(test)
            .args(["--exact", &format!("git::changes::tests::{name}")])
            .env("HOME", home.path())
            .env("GLOBE_TEST_HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .status();
        assert!(status.expect("it ran").success());
        return;
    };
    assert_eq!(std::env::var_os("HOME"), Some(home));
    let (_dir, target) = fixture();
    let root = &target.root;
    fs::write(root.join(".gitattributes"), "large filter=lfs\n").expect("file");
    fs::write(root.join("large"), "one\n").expect("file");
    fs::write(root.join("same"), "one\n").expect("file");
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "large"]);
    fs::write(root.join("large"), "two\n").expect("edit");
    let list = same(&target);
    let (_, _, text) = list
        .iter()
        .find(|(change, ..)| change.area == Area::Working)
        .expect("listed");
    let text = text.as_ref().expect("diff");
    assert!(text.contains("-ONE\n+TWO\n"), "{text}");
}

#[test]
fn a_repository_can_not_fill_the_memory() {
    let (dir, target) = fixture();
    let root = &target.root;
    fs::write(root.join("shared"), "two\n").expect("edit");
    let started = Instant::now();
    for key in [
        "core.attributesFile",
        "core.excludesFile",
        "diff.orderFile",
        "core.hooksPath",
        "commit.template",
    ] {
        git(root, &["config", key, "/dev/zero"]);
    }
    let common = target.project.join("../.git");
    let exclude = common.join("info/exclude");
    fs::remove_file(&exclude).expect("rules");
    symlink("/dev/zero", &exclude).expect("link");
    let list = guarded(MINUTE, || seen(&target)).expect("nothing of it is read");
    assert!(has(&list, 'M', "shared") && list.len() == 1, "{list:?}");
    assert!(started.elapsed() < Duration::from_secs(20));

    // Git reads the name of a branch before any setting.
    let branch = common.join("refs/heads/globe/task");
    fs::remove_file(&branch).expect("branch");
    symlink("/dev/zero", &branch).expect("link");
    let full = guarded(MINUTE, || changes(&target).map(|_| ()));
    assert!(full.is_err_and(|why| why.contains("too much memory")));
    fs::remove_file(&branch).expect("branch");

    // Globe reads this one itself.
    fs::write(&branch, format!("{}\n", target.tree.start)).expect("branch");
    let link = common.join("worktrees/thread/gitdir");
    fs::remove_file(&link).expect("registration");
    symlink("/dev/zero", &link).expect("link");
    assert!(changes(&target).is_err());
    drop(dir);
}

/// Otherwise something could change between the check and the use of it.
#[test]
fn a_guarded_job_reads_the_settings_once() {
    let (_dir, target) = fixture();
    let shared = target.root.join("shared");
    fs::set_permissions(shared, fs::Permissions::from_mode(PROGRAM)).expect("mode");
    let list = guarded(MINUTE, || {
        changes(&target)?;
        git(&target.root, &["config", "core.fileMode", "false"]);
        seen(&target)
    });
    assert!(has(&list.expect("changes"), 'M', "shared"));
    let next = guarded(MINUTE, || seen(&target)).expect("changes");
    assert!(next.is_empty(), "{next:?}");

    // Git ends with an error wherever it reads this.
    let settings = target.project.join("../.git/config");
    fs::write(target.root.join("shared"), "two\n").expect("edit");
    let broken = guarded(MINUTE, || {
        let files = changes(&target)?.files;
        fs::write(&settings, "[broken").expect("settings");
        let head = ["rev-parse", "HEAD"].map(OsStr::new);
        assert!(text(&target.root, &head).is_err());
        super::local_files(&target.root)?;
        super::committed_files(&target)?;
        count(&target, &files)
    });
    broken.expect("neither status nor diff reads it");
}

#[test]
fn a_guarded_job_leaves_nothing_behind() {
    let (_dir, target) = fixture();
    let index = target.project.join("../.git/worktrees/thread/index");
    let written = || fs::metadata(&index).and_then(|meta| meta.modified()).ok();
    fs::write(target.root.join("shared"), "two\n").expect("edit");
    let before = written();
    let folder = guarded(MINUTE, || {
        seen(&target)?;
        let folder = own_folder().expect("one was made");
        let mode = fs::metadata(&folder).expect("folder").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        Ok(folder)
    });
    assert!(!folder.expect("folder").exists());
    assert_eq!(written(), before);
}

#[test]
fn a_guarded_job_ends_in_time_and_says_so() {
    let (_dir, target) = fixture();
    let started = Instant::now();
    let late = guarded(Duration::ZERO, || changes(&target).map(|_| ()));
    assert_eq!(late, Err("Git took too long. Try again.".into()));
    assert!(started.elapsed() < Duration::from_secs(20));
    changes(&target).expect("the limit is only for that job");
}
