#![allow(clippy::unwrap_used)]

use super::*;
use globe_core::{git::Workspace, git::move_checkout, portable::Exchange};
use std::{
    cell::RefCell,
    fs,
    os::unix::fs::{DirBuilderExt as _, PermissionsExt as _, symlink},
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
            None,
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

/// A stand-in for OpenSSH that keeps what it was given and answers like the
/// receiving `globe`, with the fingerprint of the bytes that arrived.
fn receiver(root: &Path) -> PathBuf {
    let program = root.join("stand-in-ssh");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
base="${0%/*}"
printf '%s\n' "$@" > "$base/arguments"
cat > "$base/payload"
if [ -x /usr/bin/sha256sum ]; then sum=$(/usr/bin/sha256sum < "$base/payload"); else sum=$(/usr/bin/shasum -a 256 < "$base/payload"); fi
printf 'received %s\n' "${sum%% *}"
"#,
    );
    program
}

#[test]
fn a_send_is_reviewed_with_its_host_and_carries_only_what_was_reviewed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let review = review(&root);
    let package = package(&review);
    let id = package.fingerprint().unwrap();
    let program = receiver(&root);
    let remote = Destination::parse("dev@lab", "2222").unwrap();
    let exported = std::cell::Cell::new(0);
    let host = |command: Command| match command {
        Command::Move(action) => match *action {
            Action::Review { .. } => Ok(Reply::Tool(serde_json::to_value(&review).unwrap())),
            Action::Export(reviewed) => {
                assert!(*reviewed == review);
                exported.set(exported.get() + 1);
                Ok(Reply::Tool(serde_json::to_value(&package).unwrap()))
            }
            _ => panic!("a send neither inspects nor imports"),
        },
        _ => panic!("expected a move"),
    };
    let prepare = || {
        file::Prepared::send(&host, THREAD.into(), None, remote.clone(), program.clone()).unwrap()
    };

    let shown = prepare();
    assert!(shown.text.contains("Receiving host dev@lab · port 2222"));
    assert!(shown.text.contains("c.txt  (new"));
    drop(shown);
    assert_eq!(exported.get(), 0);
    assert!(!root.join("payload").exists());

    let receipt = prepare().operation.finish(&host).unwrap();
    assert_eq!(exported.get(), 1);
    assert!(receipt.text.contains(&format!("Fingerprint  {id}")));
    assert!(receipt.text.contains("Move conversation"));
    assert_eq!(
        fs::read(root.join("payload")).unwrap(),
        serde_json::to_vec(&package).unwrap()
    );
    let arguments = fs::read_to_string(root.join("arguments")).unwrap();
    assert!(arguments.contains("BatchMode=yes"));
    assert!(arguments.ends_with("--\ndev@lab\nexec globe --ssh-receive-move\n"));

    // Declining in the terminal sends nothing.
    fs::remove_file(root.join("payload")).unwrap();
    let request = Request::Send {
        thread: THREAD.into(),
        destination: remote.clone(),
        files: None,
    };
    let decline = |text: &str, word: &str| {
        assert_eq!(word, "send");
        assert!(text.contains("Receiving host"));
        Ok(false)
    };
    let answer = perform(request, &host, &decline).unwrap();
    assert_eq!(answer, "Cancelled. Nothing was sent.");
    assert_eq!(exported.get(), 1);
    assert!(!root.join("payload").exists());
}

/// A private profile with one received package in its inbox.
fn inbox(root: &Path, package: &Package) -> (PathBuf, String) {
    let home = root.join("profile");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(home.join("Incoming"))
        .unwrap();
    let id = delivery::store(
        &home.join("Incoming"),
        &serde_json::to_vec(package).unwrap(),
    )
    .unwrap();
    (home, id)
}

#[test]
fn the_inbox_of_a_chosen_profile_lists_and_loads_only_checked_packages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let package = package(&review(&root));
    let (home, id) = inbox(&root, &package);
    let arrived = delivery::received(&home).unwrap().1;
    assert_eq!(arrived.len(), 1);
    assert_eq!(arrived[0].id, id);
    let source = file::Source::Inbox {
        home: home.clone(),
        id: id.clone(),
    };
    assert_eq!(source.load().unwrap().fingerprint().unwrap(), id);
    assert_eq!(source.label(), "Globe inbox");
    // A package that changed under its name is refused.
    let stored = home.join("Incoming").join(format!("{id}.globe-move"));
    let mut changed = package.clone();
    changed.title = "Another thread".into();
    fs::remove_file(&stored).unwrap();
    write(&stored, &changed).unwrap();
    assert!(source.load().is_err());
    // So is a folder that others can read.
    fs::remove_file(&stored).unwrap();
    let inbox = home.join("Incoming");
    let mut permissions = fs::metadata(&inbox).unwrap().permissions();
    permissions.set_mode(permissions.mode() | 0o004);
    fs::set_permissions(inbox, permissions).unwrap();
    assert!(delivery::received(&home).is_err());
}

#[test]
fn only_https_or_a_local_path_can_be_cloned_for_a_move() {
    for good in [
        "https://example.invalid/team/project.git",
        "/srv/git/project",
    ] {
        assert!(adopt::address(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "git@example.invalid:team/project.git",
        "ssh://example.invalid/team/project.git",
        "http://example.invalid/team/project.git",
        "https://token@example.invalid/team/project.git",
        "https://example.invalid/team/project.git?ref=main",
        "file:///srv/git/project",
        "relative/project",
        "/srv/../etc",
        "-c core.hooksPath=/tmp/x",
    ] {
        assert!(adopt::address(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_new_project_is_cloned_only_as_reviewed_and_never_over_another_folder() {
    use globe_engine::engine::cli::ProjectRef;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let review = review(&root);
    let package = package(&review);
    let (home, id) = inbox(&root, &package);
    let origin = root.join("origin");
    let address = origin.to_string_lossy().into_owned();
    let folder = root.join("arrivals").join("project");
    let source = || file::Source::Inbox {
        home: home.clone(),
        id: id.clone(),
    };
    let prepare = |folder: &Path| {
        adopt::Adoption::prepare(source(), &address, folder, &home, adopt::After::Adding)
    };

    let shown = prepare(&folder).unwrap();
    for part in [
        format!("Clone from     {address}"),
        format!("Into           {}", folder.display()),
        format!("Fingerprint    {id}"),
        "Commits        1 not pushed".to_owned(),
        "The move file names none".to_owned(),
    ] {
        assert!(shown.text.contains(&part), "{part}\n{}", shown.text);
    }
    drop(shown);
    assert!(!folder.exists());

    // Nothing inside Globe's profile, and no address from anywhere but the person.
    assert!(prepare(&home.join("project")).is_err());
    let ssh = "git@host:a/b.git";
    assert!(adopt::Adoption::prepare(source(), ssh, &folder, &home, adopt::After::Adding).is_err());

    // A folder that somebody made during the review stays theirs.
    let taken = prepare(&folder).unwrap();
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("mine.txt"), "mine").unwrap();
    assert!(taken.finish().is_err());
    assert_eq!(fs::read_to_string(folder.join("mine.txt")).unwrap(), "mine");
    fs::remove_dir_all(root.join("arrivals")).unwrap();

    // A package that changed during the review downloads nothing.
    let replaced = prepare(&folder).unwrap();
    let stored = home.join("Incoming").join(format!("{id}.globe-move"));
    fs::remove_file(&stored).unwrap();
    let mut changed = package.clone();
    changed.title = "Another thread".into();
    write(&stored, &changed).unwrap();
    assert!(replaced.finish().is_err());
    assert!(!folder.exists());
    fs::remove_file(&stored).unwrap();
    write(&stored, &package).unwrap();

    let adopted = prepare(&folder).unwrap().finish().unwrap();
    assert_eq!(adopted.root, folder);
    assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "one\n");
    assert!(folder.join(".git/HEAD").is_file());
    let hooks = fs::read_dir(folder.join(".git/hooks"));
    assert!(!hooks.is_ok_and(|mut hooks| hooks.next().is_some()));
    // A retry finds the folder taken and clones nothing over it.
    assert!(prepare(&folder).is_err());

    // The import review that follows is bound to the same package.
    let project = globe_engine::engine::space_id(&folder);
    let destination = move_checkout::destination(&folder, &review.manifest).unwrap();
    let inspect = |fingerprint: &str| {
        let fingerprint = fingerprint.to_owned();
        let project = project.clone();
        let folder = folder.clone();
        let destination = destination.clone();
        move |command: Command| -> Result<Reply, String> {
            let Command::Move(action) = command else {
                panic!("expected a move")
            };
            assert!(matches!(*action, Action::Inspect { .. }));
            Ok(Reply::Tool(json!({
                "project":project, "name":"project", "root":folder,
                "fingerprint":fingerprint, "destination":destination
            })))
        }
    };
    let later = file::Prepared::import(
        &inspect(&"0".repeat(64)),
        ProjectRef::Id(project.clone()),
        adopted.source.clone(),
        Some(adopted.fingerprint.as_str()),
    );
    assert_eq!(later.err().as_deref(), Some(file::REPLACED));
    let next = file::Prepared::import(
        &inspect(&id),
        ProjectRef::Id(project),
        adopted.source,
        Some(adopted.fingerprint.as_str()),
    )
    .unwrap();
    assert!(next.text.contains("From  Globe inbox"));
    assert!(next.text.contains(&id));
}

#[test]
fn a_clone_names_its_address_and_a_new_folder_and_nothing_else() {
    let id = "a".repeat(64);
    let address = "https://example.invalid/team/app.git";
    assert_eq!(
        parse(&args(&format!(
            "accept {id} --clone {address} --into /work/app"
        ))),
        Ok(Request::Accept {
            fingerprint: id.clone(),
            target: Target::Clone {
                address: address.into(),
                folder: "/work/app".into(),
            },
        })
    );
    assert!(matches!(
        parse(&args("import move.json --clone /srv/git/app --into app")),
        Ok(Request::Import {
            target: Target::Clone { .. },
            ..
        })
    ));
    for bad in [
        format!("accept {id} --clone /srv/git/app"),
        format!("accept {id} --into /work/app --clone /srv/git/app"),
        format!("accept {id} --clone /srv/git/app --into /work/app --project /work"),
        format!("accept {id} --project /work --clone /srv/git/app"),
        format!("accept {id} --clone /srv/git/app --into -x"),
        "import move.json --clone /srv/git/app".to_owned(),
    ] {
        assert!(parse(&args(&bad)).is_err(), "{bad}");
    }
}

#[test]
fn a_clone_for_a_move_leaves_the_project_list_alone_and_goes_on_when_run_again() {
    use globe_engine::engine::{
        cli::{Project, ProjectRef},
        space_id,
    };
    use serde_json::json;
    use std::cell::Cell;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let review = review(&root);
    let package = package(&review);
    let (home, id) = inbox(&root, &package);
    let address = root.join("origin").to_string_lossy().into_owned();
    let around = root.join("arrivals");
    let folder = around.join("project");
    let project = space_id(&folder);
    // The window's list. A project around the new folder must never receive it.
    let projects = RefCell::new(vec![(space_id(&around), around.clone())]);
    let (listed, imports) = (Cell::new(0), RefCell::new(Vec::new()));
    let host = |command: Command| -> Result<Reply, String> {
        let action = match command {
            Command::Projects => {
                listed.set(listed.get() + 1);
                let projects = projects.borrow();
                let rows = projects.iter().map(|(id, root)| Project {
                    id: id.clone(),
                    title: "Project".into(),
                    workspace_root: root.clone(),
                });
                return Ok(Reply::Projects(rows.collect()));
            }
            Command::Move(action) => *action,
            _ => panic!("unexpected command"),
        };
        match action {
            Action::Inspect {
                project: ProjectRef::Id(asked),
                package,
            } => {
                assert_eq!(asked, project);
                assert_eq!(package.fingerprint().unwrap(), id);
                let destination = move_checkout::destination(&folder, &review.manifest).unwrap();
                Ok(Reply::Tool(json!({
                    "project":asked, "name":"project", "root":folder,
                    "fingerprint":id, "destination":destination
                })))
            }
            Action::Import { approved, package } => {
                assert_eq!(approved.project, project);
                assert_eq!(package.fingerprint().unwrap(), approved.fingerprint);
                // Like the host, one package makes one conversation in a project.
                let created = imports.borrow().is_empty();
                imports.borrow_mut().push(approved.fingerprint.clone());
                Ok(Reply::Tool(json!({
                    "threadId":THREAD, "checkout":folder.join("copy"), "created":created
                })))
            }
            _ => panic!("only reviews and imports"),
        }
    };
    let (asked, answer) = (RefCell::new(Vec::new()), Cell::new(false));
    let ask = |text: &str, word: &str| {
        asked.borrow_mut().push((text.to_owned(), word.to_owned()));
        Ok(answer.get())
    };
    let last = || asked.borrow().last().cloned().unwrap();
    let source = || file::Source::Inbox {
        home: home.clone(),
        id: id.clone(),
    };
    let run = |address: &str| adopt::run(&host, &ask, source(), address, &folder, &home);

    // An address that a clone for a move can't use stops before anything.
    assert!(run("https://token@example.invalid/team/app.git").is_err());
    assert!(asked.borrow().is_empty());

    // A new folder needs no host. Declining downloads nothing.
    assert_eq!(run(&address).unwrap(), "Cancelled. Nothing was downloaded.");
    let (text, word) = last();
    assert_eq!(word, "clone");
    for part in [
        format!("Clone from     {address}"),
        format!("Into           {}", folder.display()),
        format!("Fingerprint    {id}"),
        "leaves your projects as they are".to_owned(),
    ] {
        assert!(text.contains(&part), "{part}\n{text}");
    }
    assert!(!text.contains("adds the new folder as a project"));
    assert!(!around.exists());

    answer.set(true);
    let cloned = run(&address).unwrap();
    assert!(cloned.contains(&format!("Cloned into {}", folder.display())));
    assert!(cloned.contains(&id) && cloned.contains("Run the same command again"));
    assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "one\n");
    assert_eq!(listed.get(), 0);
    let head = fs::read_to_string(folder.join(".git/HEAD")).unwrap();

    // Run again before the window adds the folder: nothing is cloned over it,
    // nothing is asked and nothing reaches the project around it.
    let before = asked.borrow().len();
    let error = run(&address).unwrap_err();
    assert!(error.contains("run the same command again"), "{error}");
    assert_eq!(asked.borrow().len(), before);
    assert_eq!(listed.get(), 1);
    assert_eq!(fs::read_to_string(folder.join(".git/HEAD")).unwrap(), head);
    assert_eq!(fs::read_dir(&around).unwrap().count(), 1);

    // Once the folder is a project, the same command reviews the import there.
    projects
        .borrow_mut()
        .push((project.clone(), folder.clone()));
    answer.set(false);
    assert_eq!(run(&address).unwrap(), "Cancelled. Nothing was imported.");
    let (text, word) = last();
    assert_eq!(word, "import");
    let skipped = format!(
        "{} is a project already. Nothing is cloned.",
        folder.display()
    );
    assert!(text.starts_with(&skipped), "{text}");
    assert!(text.contains(&id) && text.contains("From  Globe inbox"));
    assert!(imports.borrow().is_empty());

    answer.set(true);
    assert!(run(&address).unwrap().starts_with("Imported"));
    // A replay sends the same package to the same project and clones nothing.
    assert!(run(&address).unwrap().contains("already imported"));
    assert_eq!(*imports.borrow(), [id.clone(), id.clone()]);
    assert_eq!(fs::read_dir(&around).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(folder.join(".git/HEAD")).unwrap(), head);
}
