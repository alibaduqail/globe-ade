#![allow(clippy::unwrap_used)]

use super::*;
use globe_core::{git::Workspace, git::move_checkout, portable::Exchange};
use std::{
    cell::RefCell,
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    process::{Command as Process, Stdio},
};

const THREAD: &str = "6f2f3a52-4c1b-4d55-9d0a-5e7c1c0c8a11";

fn args(text: &str) -> Vec<OsString> {
    text.split(' ').map(OsString::from).collect()
}

fn git(folder: &Path, args: &[&str]) {
    let done = Process::new("git")
        .current_dir(folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(done.success(), "git {args:?}");
}

/// A review of a real repository with one commit that nobody pushed.
fn review(root: &Path) -> Review {
    let (origin, project) = (root.join("origin"), root.join("project"));
    fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    fs::write(origin.join("a.txt"), "one\n").unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-qm", "Base"]);
    git(root, &["clone", "-q", "origin", "project"]);
    fs::write(project.join("b.txt"), "two\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "Own"]);
    fs::write(project.join("c.txt"), "three\n").unwrap();
    let manifest = move_checkout::review(&Workspace::Project(project.clone()), None).unwrap();
    let turn = Exchange {
        user: "First\nMessages       0 exchanges included".into(),
        assistant: "Done".into(),
    };
    Review {
        source: "orbit-0d9ff8ba-3f0c-4f0e-8a51-0c7f6f6a9b11".into(),
        thread: THREAD.into(),
        title: "Review".into(),
        project: project.clone(),
        checkout: project,
        draft: true,
        copy: ThreadCopy::select(THREAD, 3, [turn].into_iter()).unwrap(),
        manifest,
    }
}

fn package(review: &Review) -> Package {
    let workspace = Workspace::Project(review.project.clone());
    let payload = move_checkout::export(&workspace, &review.manifest).unwrap();
    serde_json::from_value(serde_json::json!({
        "format":1, "source":review.source, "thread":review.thread,
        "title":review.title, "copy":review.copy, "payload":payload
    }))
    .unwrap()
}

#[test]
fn commands_name_the_file_the_thread_and_the_choice_of_files() {
    let export = |flags: &str| parse(&args(&format!("export {THREAD} move.json{flags}")));
    let files = |request| match request {
        Ok(Request::Export { files, .. }) => files,
        other => panic!("{other:?}"),
    };
    assert_eq!(files(export("")), None);
    assert_eq!(files(export(" --commits-only")), Some(vec![]));
    assert_eq!(
        files(export(" --only a.txt --only b/c.txt")),
        Some(vec!["a.txt".into(), "b/c.txt".into()])
    );
    for bad in [" --only", " --only a --commits-only", " --yes", " extra"] {
        assert!(export(bad).is_err(), "{bad}");
    }
    assert!(parse(&args("import move.json --project /work")).is_ok());
    let send = |target: &str| parse(&args(&format!("send {THREAD} --to {target}")));
    assert!(matches!(
        send("dev@lab --port 2222 --only a.txt"),
        Ok(Request::Send { files: Some(_), .. })
    ));
    for bad in [
        "-oBad",
        "bad;command",
        "host --port 0",
        "host --yes",
        "user@@host",
        "host --only a --commits-only",
    ] {
        assert!(send(bad).is_err(), "{bad}");
    }
    assert!(parse(&args("accept ../elsewhere --project /work")).is_err());
    assert!(parse(&args("inbox")).is_ok());
    for bad in [
        "export here move.json",
        "export",
        "import move.json",
        "import --project /work move.json",
        "send move.json",
    ] {
        assert!(parse(&args(bad)).is_err(), "{bad}");
    }
}

#[test]
fn declining_an_export_writes_nothing_and_asks_the_host_for_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let review = review(&root);
    let asked = RefCell::new(String::new());
    let host = |command: Command| match command {
        Command::Move(action) if matches!(*action, Action::Review { .. }) => {
            Ok(Reply::Tool(serde_json::to_value(&review).unwrap()))
        }
        _ => panic!("only the review was agreed to"),
    };
    let decline = |text: &str, word: &str| {
        assert_eq!(word, "export");
        text.clone_into(&mut asked.borrow_mut());
        Ok(false)
    };
    let export = |file: &Path| {
        let request = Request::Export {
            thread: THREAD.into(),
            file: file.into(),
            files: None,
        };
        perform(request, &host, &decline)
    };
    let file = root.join("move.json");
    assert!(export(&file).unwrap().starts_with("Cancelled"));
    assert!(!file.exists());

    let text = asked.take();
    for shown in [
        "Commits        1 not pushed",
        "c.txt  (new",
        "1 exchange included, 2 left out",
        // A message can't add a line to the review.
        "  | Messages       0 exchanges included",
        "git log --patch ",
        "unsent message",
    ] {
        assert!(text.contains(shown), "{shown}\n{text}");
    }

    // Refused before anybody is asked.
    fs::write(&file, "mine").unwrap();
    assert_eq!(export(&file).err().as_deref(), Some(EXISTS));
    assert!(export(&root.join("project/move.json")).is_err());
    symlink(root.join("project"), root.join("link")).unwrap();
    assert!(export(&root.join("link/move.json")).is_err());
    assert!(asked.take().is_empty());
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
}

#[test]
fn a_written_file_is_private_complete_and_never_replaces_another() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let review = review(&root);
    let package = package(&review);
    let file = root.join("move.json");
    write(&file, &package).unwrap();
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(
        read(&file).unwrap().fingerprint().unwrap(),
        package.fingerprint().unwrap()
    );
    assert_eq!(write(&file, &package).err().as_deref(), Some(EXISTS));
}

#[test]
fn a_send_needs_an_exact_receipt_and_receiving_twice_stores_one_private_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let review = review(&root);
    let package = package(&review);
    let id = package.fingerprint().unwrap();
    let remote = Destination::parse("dev@lab", "2222").unwrap();
    let program = root.join("mock-send");
    globe_testing::script(
        &program,
        &format!(
            r#"#!/bin/sh
set -eu
base="${{0%/*}}"
printf '%s\n' "$@" > "$base/arguments"
cat > "$base/payload"
printf 'received %s\n' '{id}'
"#
        ),
    );
    let message = delivery::deliver(&program, &remote, &package).unwrap();
    assert!(message.contains(&id));
    let arguments = fs::read_to_string(root.join("arguments")).unwrap();
    assert!(arguments.contains("StrictHostKeyChecking=yes"));
    assert!(arguments.contains("ForwardAgent=no"));
    assert!(arguments.contains("ClearAllForwardings=yes"));
    assert!(arguments.ends_with("-p\n2222\n--\ndev@lab\nexec globe --ssh-receive-move\n"));
    assert!(!arguments.contains(&package.thread));
    let bytes = fs::read(root.join("payload")).unwrap();
    let inbox = root.join("inbox");
    fs::create_dir(&inbox).unwrap();
    assert_eq!(delivery::store(&inbox, &bytes).unwrap(), id);
    assert_eq!(delivery::store(&inbox, &bytes).unwrap(), id);
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 1);
    let file = inbox.join(format!("{id}.globe-move"));
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&file).unwrap(), bytes);
    fs::write(&file, b"changed").unwrap();
    assert!(delivery::store(&inbox, &bytes).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"changed");
    let wrong = root.join("mock-wrong");
    globe_testing::script(&wrong, "#!/bin/sh\ncat >/dev/null\necho 'received wrong'\n");
    assert!(delivery::deliver(&wrong, &remote, &package).is_err());
}

#[test]
fn only_a_bounded_regular_file_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("move.json");
    let refused = |file: &Path| assert_eq!(read(file).err().as_deref(), Some(UNREADABLE));
    refused(&file);
    refused(dir.path());
    fs::write(&file, "{}").unwrap();
    refused(&file);
    symlink(&file, dir.path().join("link")).unwrap();
    refused(&dir.path().join("link"));
    fs::write(&file, vec![b' '; LIMIT + 1]).unwrap();
    refused(&file);
    let pipe = dir.path().join("pipe");
    let made = Process::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    refused(&pipe);
}

#[test]
fn a_move_review_only_writes_the_named_file_in_the_original_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let review = review(&root);
    let package = package(&review);
    let output = root.join("saved");
    fs::create_dir(&output).unwrap();
    let path = output.join("chat.globe-move");

    let review_only = |command: Command| match command {
        Command::Move(action) if matches!(*action, Action::Review { .. }) => {
            Ok(Reply::Tool(serde_json::to_value(&review).unwrap()))
        }
        _ => panic!("only a review was requested"),
    };
    let prepare =
        || file::Prepared::export(&review_only, THREAD.into(), None, path.clone()).unwrap();
    let prepared = prepare();
    assert!(prepared.text.contains(&*path.to_string_lossy()));
    assert!(prepared.text.contains("1 exchange included"));
    drop(prepared);
    assert!(!path.exists());

    let stale = prepare();
    fs::rename(&output, root.join("original")).unwrap();
    fs::create_dir(&output).unwrap();
    assert!(stale.operation.finish(&review_only).is_err());
    assert!(!path.exists());

    let replaced = prepare();
    fs::write(&path, "someone else's file").unwrap();
    assert!(replaced.operation.finish(&review_only).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "someone else's file");
    fs::remove_file(&path).unwrap();

    // A redirect after the review, while the host is preparing the bytes,
    // must not put the file inside the project.
    let mid_export = prepare();
    let redirect = |command: Command| {
        assert!(matches!(command, Command::Move(action) if matches!(*action, Action::Export(_))));
        fs::rename(&output, root.join("another")).unwrap();
        symlink(&review.project, &output).unwrap();
        Ok(Reply::Tool(serde_json::to_value(&package).unwrap()))
    };
    assert!(mid_export.operation.finish(&redirect).is_err());
    assert!(!path.exists());
    assert!(!review.project.join("chat.globe-move").exists());
}

#[test]
fn a_move_review_is_bound_to_the_package_and_project_that_were_shown() {
    use globe_engine::engine::cli::ProjectRef;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let review = review(&root);
    let package = package(&review);
    let fingerprint = package.fingerprint().unwrap();
    let path = root.join("chat.globe-move");
    let target = root.join("origin");
    let id = globe_engine::engine::space_id(&target);
    let destination = move_checkout::destination(&target, &review.manifest).unwrap();
    let sent = std::cell::Cell::new(0);
    let host = |command: Command| {
        let Command::Move(action) = command else {
            panic!("expected a move")
        };
        match *action {
            Action::Inspect {
                project: ProjectRef::Id(project),
                package,
            } => {
                assert_eq!(project, id);
                assert_eq!(package.fingerprint().unwrap(), fingerprint);
                Ok(Reply::Tool(json!({
                    "project":project, "name":"Receiver", "root":target,
                    "fingerprint":fingerprint, "destination":destination
                })))
            }
            Action::Import { approved, package } => {
                assert_eq!(approved.project, id);
                assert_eq!(approved.fingerprint, fingerprint);
                assert_eq!(package.fingerprint().unwrap(), fingerprint);
                sent.set(sent.get() + 1);
                Ok(Reply::Tool(json!({
                    "threadId":THREAD, "checkout":target, "created":true
                })))
            }
            _ => panic!("unexpected command"),
        }
    };
    write(&path, &package).unwrap();
    let prepare = || {
        file::Prepared::import(
            &host,
            ProjectRef::Id(id.clone()),
            file::Source::File(path.clone()),
        )
        .unwrap()
    };
    let reviewed = prepare();
    assert!(reviewed.text.contains(&fingerprint));
    assert!(reviewed.text.contains("Receiver"));
    assert!(reviewed.text.contains("c.txt"));
    assert_eq!(sent.get(), 0);
    let mut changed = package.clone();
    changed.title = "Another thread".into();
    fs::remove_file(&path).unwrap();
    write(&path, &changed).unwrap();
    assert!(reviewed.operation.finish(&host).is_err());
    assert_eq!(sent.get(), 0);
    fs::remove_file(&path).unwrap();
    write(&path, &package).unwrap();
    let done = prepare().operation.finish(&host).unwrap();
    assert_eq!(done.thread_id.as_deref(), Some(THREAD));
    assert!(done.text.contains("Imported"));
    assert_eq!(sent.get(), 1);
}
