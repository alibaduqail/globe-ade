//! Two independent direct clients and a disposable Git project. All requests
//! go through the same client RPC implementation the desktop uses.
use super::{Access, Client, Fixture, token};
use std::{fs, path::Path, process::Command as Process};
use t3_client::{Command, DiffRequest, Event, FileRequest, Files, ModelSelection, Read, Workspace};

impl Fixture {
    pub(super) fn repository(&self) {
        let root = &self.shown.root;
        let git = |args: &[&str]| {
            let status = Process::new("/usr/bin/git")
                .current_dir(root)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "user.name=Globe",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        git(&["init", "--quiet", "--template=", "-b", "main"]);
        fs::write(root.join("README.md"), "Initial text\n").unwrap();
        fs::write(root.join(".gitignore"), "received\ndeliveries\nrelease\n").unwrap();
        git(&["add", "README.md", ".gitignore"]);
        git(&["commit", "--quiet", "-m", "Base"]);
        fs::write(root.join("untracked-note"), "Personal note").unwrap();
    }
    pub(super) fn launch(&self, client: &Client, workspace: Workspace, text: &str) -> String {
        client.send(Command::Launch {
            project_id: self.shown.id(),
            title: "Workspace review".into(),
            model_selection: ModelSelection::new("claudeAgent", "default"),
            workspace,
            plan: false,
            images: vec![],
            text: text.into(),
        });
        client.wait_for("an accepted launch", |event| match event {
            Event::Launched(id) => Some(id),
            _ => None,
        })
    }
}

#[test]
fn connected_git_reviews_and_edits_real_staging_without_file_or_agent_grants() {
    use t3_client::{CommitOutcome, Error, IndexAction};
    let f = Fixture::new();
    f.repository();
    let root = &f.shown.root;
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
    ] {
        assert!(
            Process::new("/usr/bin/git")
                .current_dir(root)
                .args(["config", "--local", key, value])
                .status()
                .unwrap()
                .success()
        );
    }
    let id = f.seed(&f.shown, "Commit review");
    let server = f.grant(Access {
        git_write: true,
        ..Default::default()
    });
    let client = Client::new(&server, &token());
    let shell = client.start(false);
    let checkout = shell.checkout(&id).unwrap();
    client.send(Command::Open(id));
    client.wait_for("checkout", |event| {
        matches!(event, Event::Thread(_)).then_some(())
    });
    let status = || {
        client.wait_for("Git status", |event| match event {
            Event::GitStatus { result, .. } => Some(result.unwrap()),
            _ => None,
        })
    };
    let committed = || {
        client.wait_for("commit result", |event| match event {
            Event::Committed { result, .. } => Some(result),
            _ => None,
        })
    };
    let read = || {
        client.send(Command::GitStatus(checkout.clone()));
        status()
    };
    let edit = |snapshot, action| {
        client.send(Command::Index {
            status: snapshot,
            action,
        });
        status()
    };
    fs::write(root.join("README.md"), "First edit\n").unwrap();
    let before = read();
    let selected = || vec!["README.md".to_owned()];
    assert!(before.index().unwrap().unstaged("README.md"));
    let staged = edit(before, IndexAction::Stage(selected()));
    assert!(staged.index().unwrap().staged("README.md"));
    let undone = edit(staged, IndexAction::Unstage(selected()));
    assert!(!undone.index().unwrap().staged("README.md"));
    let staged = edit(undone, IndexAction::Stage(selected()));
    let preview = edit(staged, IndexAction::Preview);
    assert!(preview.staged_patch().unwrap().contains("+First edit"));
    client.send(Command::Index {
        status: preview,
        action: IndexAction::CommitStaged("First".into()),
    });
    assert!(matches!(
        committed(),
        Ok(CommitOutcome::Created { sha: Some(_) })
    ));
    fs::write(root.join("README.md"), "Second edit\n").unwrap();
    let stale = read();
    fs::write(root.join("README.md"), "Third edit\n").unwrap();
    let submit = |status| {
        client.send(Command::Commit {
            status,
            paths: selected(),
            message: "Third".into(),
        });
        committed()
    };
    assert_eq!(submit(stale), Err(Error::StaleSelection));
    assert!(matches!(
        submit(read()),
        Ok(CommitOutcome::Created { sha: Some(_) })
    ));
    let after = read();
    assert_eq!(after.files().len(), 1);
    assert_eq!(after.files()[0].path, "untracked-note");
    assert_eq!(
        fs::read_to_string(root.join("README.md")).unwrap(),
        "Third edit\n"
    );
}

#[test]
fn review_diffs_are_immutable_and_live_text_requires_the_file_grant() {
    let f = Fixture::new();
    f.repository();
    let server = f.grant(Access {
        operate: true,
        changes: true,
        files: false,
        workflows: false,
        mcp_apps: false,
        edit_files: false,
        terminal: false,
        git_write: false,
        issues: false,
        edit_issues: false,
    });
    let owner = Client::new(&server, &token());
    owner.start(true);
    let id = f.launch(&owner, Workspace::Worktree, "record-change");
    owner.send(Command::Open(id.clone()));
    let ready = owner.wait_for("the saved turn", |event| match event {
        Event::Thread(t) if t.id == id && t.reviewable_turns().contains(&1) => Some(t),
        _ => None,
    });
    assert!(!ready.activity.is_empty());
    for item in &ready.activity {
        assert!(!item.label.contains("private"));
        assert!(!item.detail.contains("private"));
    }
    let file_server = f.grant(Access {
        files: true,
        ..Default::default()
    });
    let reader = Client::new(&file_server, &token());
    let shell = reader.start_with_files(false, true);
    let checkout = shell.checkout(&id).unwrap();
    assert!(checkout.worktree);
    assert_ne!(Path::new(&checkout.cwd), f.shown.root);
    assert_eq!(
        fs::read_to_string(f.shown.root.join("README.md")).unwrap(),
        "Initial text\n"
    );
    let local = Path::new(&checkout.cwd).join("README.md");
    assert!(
        fs::read_to_string(&local)
            .unwrap()
            .contains("Recorded work 1")
    );
    fs::write(&local, "Later unsaved workspace change\n").unwrap();
    owner.send(Command::Diff(DiffRequest {
        request_id: uuid::Uuid::new_v4(),
        thread_id: id.clone(),
        from_turn_count: 0,
        to_turn_count: 1,
        ignore_whitespace: false,
    }));
    let diff = owner.wait_for("an immutable patch", |event| match event {
        Event::Diff { result, .. } => Some(result.unwrap()),
        _ => None,
    });
    assert!(diff.diff.contains("+Recorded work 1"), "{}", diff.diff);
    assert!(!diff.diff.contains("Later unsaved"));
    assert!(!diff.diff.contains("private command"));
    reader.send(Command::Open(id.clone()));
    let transcript = reader.wait_for("the text-only thread", |event| match event {
        Event::Thread(t) if t.id == id => Some(t),
        _ => None,
    });
    assert!(transcript.reviewable_turns().is_empty() && transcript.activity.is_empty());
    let files = |operation| {
        reader.send(Command::Files(FileRequest {
            checkout: checkout.clone(),
            operation,
        }));
        reader.wait_for("tracked checkout data", |event| match event {
            Event::Files { result, .. } => Some(result),
            _ => None,
        })
    };
    let list = files(Read::Search("readme".into())).unwrap();
    assert!(matches!(&*list, Files::List{paths,truncated:false} if paths==&["README.md"]));
    let contents = files(Read::Open("README.md".into())).unwrap();
    assert!(
        matches!(&*contents, Files::Text(preview) if preview.contents()=="Later unsaved workspace change\n")
    );
    assert!(files(Read::Open("received".into())).is_err());
    fs::remove_file(&local).unwrap();
    std::os::unix::fs::symlink(f.shown.root.join("untracked-note"), &local).unwrap();
    assert!(files(Read::Open("README.md".into())).is_err());

    // A normal transcript token still grants neither access to files nor
    // permission to request the patch.
    let basic = f.listen(false);
    let plain = Client::new(&basic, &token());
    plain.start(false);
    plain.send(Command::Open(id));
    let public = plain.until_reply("reply 1");
    assert!(public.activity.is_empty() && public.checkpoints.is_empty());
}

#[test]
fn an_active_turn_can_take_one_supervised_followup_without_repeating_it() {
    let f = Fixture::new();
    let server = f.listen(true);
    let first = Client::new(&server, &token());
    first.start(true);
    let id = f.launch(&first, Workspace::Root, "wait-for-release");
    let second = Client::new(&server, &token());
    let view = second.start(true);
    let active = view
        .threads
        .iter()
        .find(|thread| thread.id == id)
        .unwrap()
        .clone();
    assert!(active.active_run_id.is_some());
    second.send(Command::Open(id.clone()));
    second.wait_for("the pending turn", |event| match event {
        Event::Thread(t)
            if t.messages
                .first()
                .is_some_and(|m| m.text == "wait-for-release") =>
        {
            Some(())
        }
        _ => None,
    });
    second.send(Command::Send {
        thread: active,
        text: "Queued follow-up".into(),
        images: vec![],
        model_selection: None,
        steer: None,
    });
    second.wait_for("queue acknowledgement", |event| {
        matches!(event, Event::Accepted {thread_id} if thread_id==id).then_some(())
    });
    assert_eq!(f.engine.thread(&id).unwrap().queue().len(), 1);
    assert!(!f.shown.root.join("deliveries").exists());
    fs::write(f.shown.root.join("release"), "ready").unwrap();
    let result = second.until_reply("reply 2");
    let messages: Vec<_> = result.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        messages,
        ["wait-for-release", "reply 1", "Queued follow-up", "reply 2"]
    );
    assert_eq!(
        fs::read_to_string(f.shown.root.join("deliveries")).unwrap(),
        "1\n2\n"
    );
}

#[test]
fn two_editors_must_review_the_other_clients_saved_text() {
    use t3_client::{Error, FileSave};
    let fixture = Fixture::new();
    fixture.repository();
    let id = fixture.seed(&fixture.shown, "Editing");
    let file = fixture.shown.root.join("README.md");
    let original = "\u{feff}Crème 🦀\r\nSecond\r\n";
    fs::write(&file, original).unwrap();
    let listener = fixture.grant(Access {
        edit_files: true,
        ..Default::default()
    });
    let open = || {
        let client = Client::new(&listener, &token());
        let Event::Config(config) = client.next() else {
            panic!("missing config")
        };
        assert!(config.can_read_files && config.can_write_files);
        assert!(!config.can_use_terminal && !config.can_operate);
        let Event::Shell(shell) = client.next() else {
            panic!("missing shell")
        };
        let checkout = shell.checkout(&id).unwrap();
        client.send(Command::Open(id.clone()));
        client.until_reply("fixture answer");
        (client, checkout)
    };
    let (one, checkout) = open();
    let (two, other) = open();
    assert_eq!(checkout, other);
    let read = |client: &Client| {
        client.send(Command::Files(FileRequest {
            checkout: checkout.clone(),
            operation: Read::Open("README.md".into()),
        }));
        client.wait_for("the editor preview", |event| match event {
            Event::Files { result, .. } => Some(result.unwrap()),
            _ => None,
        })
    };
    let change = |files: &Files, text: &str| {
        let Files::Text(file) = files else {
            panic!("expected text")
        };
        assert!(file.edit_text().is_some());
        FileSave::new(&checkout, file, text).unwrap()
    };
    let save = |client: &Client, edit: FileSave| {
        client.send(Command::SaveFile(edit.clone()));
        client.wait_for("one editor response", |event| match event {
            Event::FileSaved { request, result } => {
                assert!(request == edit);
                Some(result)
            }
            _ => None,
        })
    };
    let first = read(&one);
    let second = read(&two);
    let write = change(&first, "First\n");
    assert!(matches!(
        save(&two, write.clone()),
        Err(Error::StaleSelection)
    ));
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    let newer = save(&one, write).unwrap();
    let stale = change(&second, "Second\n");
    assert!(matches!(save(&two, stale), Err(Error::FileChanged)));
    assert_eq!(fs::read_to_string(&file).unwrap(), "\u{feff}First\r\n");
    let next = change(&newer, "Recent\n");
    save(&one, next).unwrap();
    let latest = read(&two);
    save(&two, change(&latest, "Reviewed\n")).unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), "\u{feff}Reviewed\r\n");
}

#[test]
fn nested_checkpoint_diffs_require_the_changes_grant_and_the_original_checkout() {
    use globe_core::git::{self, NestedWorktree, Stop, Target};
    use globe_engine::history::{Record, Source};
    let f = Fixture::new();
    f.repository();
    let archive = f.engine.archive().unwrap();
    let mut record = Record::new(f.shown.root.clone());
    let id = record.id.clone();
    let root = archive.worktree_root(&record);
    let stores = archive.root().join("kept");
    let stop = Stop::default();
    let tree = git::create(&record.project, &root, "review", None, &stop).unwrap();
    let target = Target {
        root,
        project: record.project.clone(),
        tree: tree.clone(),
    };
    record = record.in_worktree(tree);
    let project = target.project.join("packages/api");
    fs::create_dir_all(&project).unwrap();
    git::init(&project).unwrap();
    let child = NestedWorktree::plan(&target, &project).unwrap();
    child.create(&stop).unwrap();
    let file = child.target().root.join("entry");
    fs::write(&file, "child before\n").unwrap();
    let before = git::keep(&target, &stores, &id, true, &stop).unwrap();
    fs::write(&file, "child after\n").unwrap();
    fs::write(target.root.join("README.md"), "root after\n").unwrap();
    let after = git::keep(&target, &stores, &id, false, &stop).unwrap();
    fs::write(&file, "private later edit\n").unwrap();
    record
        .session
        .import_exchange("First".into(), "Reply".into());
    record.sources.insert(
        0,
        Source {
            kept: Some(before),
            after: Some(after),
            ..Default::default()
        },
    );
    f.engine.adopt(record, Default::default());
    for changes in [false, true] {
        let server = f.grant(Access {
            changes,
            ..Default::default()
        });
        let client = Client::new(&server, &token());
        client.start(false);
        client.send(Command::Open(id.clone()));
        let view = client.wait_for("checkpoint metadata", |event| match event {
            Event::Thread(thread) if thread.id == id => Some(thread),
            _ => None,
        });
        assert_eq!(view.reviewable_turns().contains(&1), changes);
        let query = || {
            client.send(Command::Diff(DiffRequest {
                request_id: uuid::Uuid::new_v4(),
                thread_id: id.clone(),
                from_turn_count: 0,
                to_turn_count: 1,
                ignore_whitespace: false,
            }));
            client.wait_for("repository patches", |event| match event {
                Event::Diff { result, .. } => Some(result),
                _ => None,
            })
        };
        if !changes {
            assert!(view.checkpoints.is_empty());
            assert!(query().is_err());
            continue;
        }
        assert_eq!(view.checkpoints.len(), 4);
        let patch = query().unwrap();
        assert!(patch.diff.contains("+root after"));
        assert_eq!(patch.repositories.len(), 1);
        assert_eq!(patch.repositories[0].name, "packages/api");
        assert!(
            patch.repositories[0]
                .diff
                .contains("-child before\n+child after")
        );
        assert!(!patch.repositories[0].diff.contains("private"));
        fs::rename(&child.target().root, target.root.join("moved")).unwrap();
        assert!(query().is_err());
    }
}

#[test]
fn connected_issues_list_and_read_only_the_paired_project() {
    use globe_core::{
        git::issues::{
            State,
            browse::{Items, Query, Request},
        },
        login_shell,
    };
    use std::{env, path::PathBuf};
    use t3_client::Error;
    use uuid::Uuid;

    // Isolate the host's CLI lookup from installed trackers and concurrent tests.
    const FIXTURE: &str = "GLOBE_TEST_ISSUES_DIR";
    let Some(home) = env::var_os(FIXTURE).map(PathBuf::from) else {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        globe_testing::script(
            &root.join("gh"),
            r#"#!/bin/sh
set -eu
echo "$*" >> "$HOME/requests"
test "$1" = api && test "$3" = --hostname && test "$4" = github.com && test "$6" = GET || exit 1
item='{"id":42,"number":7,"html_url":"https://github.com/acme/example/issues/7","state":"open","title":"Lost draft","body":"Check the editor\nAuthorization: Bearer PRIVATE","created_at":"2026-01-01","updated_at":"2026-01-02","comments":1,"user":{"login":"reader"}}'
case "$2" in
  search/issues\?*repo%3Aacme%2Fexample*lost*page=1) printf '{"total_count":27,"items":[%s]}' "$item" ;;
  repos/acme/example/issues/7) printf '%s' "$item" ;;
  repos/acme/example/issues/7/comments\?*) printf '[{"id":3,"body":"Reproduced in %s","created_at":"2026-01-03"}]' "$(cat "$HOME/project")" ;;
  *) exit 2 ;;
esac
"#,
        );
        let status = Process::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "workspace::connected_issues_list_and_read_only_the_paired_project",
            ])
            .env_clear()
            .env(FIXTURE, &root)
            .env("HOME", &root)
            .env(
                "PATH",
                env::join_paths([root.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                    .unwrap(),
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(status.success());
        let log = fs::read_to_string(root.join("requests")).unwrap();
        assert_eq!(log.lines().count(), 3, "{log}");
        assert!(log.lines().all(|line| line.ends_with("--method GET")));
        return;
    };
    login_shell::use_controller_path();
    assert_eq!(login_shell::find("gh"), Some(home.join("gh")));
    let fixture = Fixture::new();
    fixture.repository();
    fs::write(home.join("project"), fixture.shown.root.to_str().unwrap()).unwrap();
    let origin = |repo: &str| {
        assert!(
            Process::new("/usr/bin/git")
                .current_dir(&fixture.shown.root)
                .args(["config", "remote.origin.url", repo])
                .status()
                .unwrap()
                .success()
        );
    };
    origin("https://github.com/acme/example.git");
    let access = Access {
        issues: true,
        ..Default::default()
    };
    let listener = fixture.grant(access);
    let url = format!("http://127.0.0.1:{}", listener.port());
    let code = listener.issue_pairing_code(access).unwrap();
    let client = Client::from_connection(t3_client::Connection::pair(&url, &code).unwrap());
    let shell = client.start(false);
    assert!(shell.threads.is_empty());
    let ask = |project_id, request| {
        let request_id = Uuid::new_v4();
        client.send(Command::Issues {
            request_id,
            query: Query {
                project_id,
                page: 1,
                request,
            },
        });
        client.wait_for("project issues", |event| match event {
            Event::Issues {
                request_id: id,
                result,
            } if id == request_id => Some(result),
            _ => None,
        })
    };
    let read = Request::Read { number: 7 };
    assert!(matches!(
        ask(fixture.hidden.id(), read.clone()),
        Err(Error::StaleSelection)
    ));
    let list = ask(
        fixture.shown.id(),
        Request::List {
            state: Some(State::Open),
            query: "lost".into(),
        },
    )
    .unwrap();
    assert!(list.more);
    let Items::List(rows) = &list.items else {
        panic!("expected issues")
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "Lost draft");
    let detail = ask(fixture.shown.id(), read.clone()).unwrap();
    let Items::Read {
        issue,
        body,
        comments,
        comments_unavailable,
    } = &detail.items
    else {
        panic!("expected issue detail")
    };
    assert_eq!(issue.number, 7);
    assert!(body.contains("Check the editor") && !body.contains("PRIVATE"));
    assert!(!*comments_unavailable);
    assert_eq!(comments[0].body, "Reproduced in [project]");
    assert!(
        !serde_json::to_string(&*detail)
            .unwrap()
            .contains(fixture.shown.root.to_str().unwrap())
    );
    origin("https://github.com/other/repository.git");
    assert!(matches!(
        ask(fixture.shown.id(), read),
        Err(Error::Rejected)
    ));
}
