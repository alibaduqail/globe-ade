use super::{
    Pending, Server, Target,
    inspect::{Loaded, Panel},
};
use crate::shell::tests::{click, setup};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use std::{
    env,
    sync::Arc,
    time::{Duration, Instant},
};
use t3_client::{DiffRequest, RepositoryDiff, TurnDiff};

mod connected_write;
mod issue_changes;
mod steering;
mod topics;

#[gpui::test]
fn local_and_connected_views_do_not_share_input_or_privileges(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(740.), px(500.)));
    w.simulate_input("Keep this local draft");
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let server = shell.read_with(w, |shell, _| shell.server_view().expect("server page"));
    assert!(w.debug_bounds("composer").is_none());
    assert!(w.debug_bounds("connect-direct").is_some());
    w.simulate_input("http://example.invalid");
    click(w, "use-token");
    w.simulate_input("never-transmitted");
    click(w, "connect-direct");
    w.run_until_parked();
    server.read_with(w, |server, cx| {
        assert!(server.link.is_none());
        assert!(server.problem.is_some());
        assert!(
            !server
                .problem
                .as_deref()
                .unwrap()
                .contains("never-transmitted")
        );
        assert!(server.credential.read(cx).value().is_empty());
    });
    click(w, "back-to-local");
    w.run_until_parked();
    assert!(w.debug_bounds("environment-header").is_none());
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Keep this local draft")
    );
}

#[gpui::test]
fn connected_files_stay_in_their_draft_until_an_authorized_send(cx: &mut TestAppContext) {
    use super::fixture::{Fixture, config};
    use gpui::{ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths};
    use t3_client::{Command, Event};
    let mut f = Fixture::new(cx, false);
    let mut access = config(false);
    access.can_upload_images = true;
    access.can_upload_files = true;
    f.event(Event::Config(access.clone()));
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("costs.csv");
    std::fs::write(&path, b"cost,amount\nfood,42").unwrap();
    let server = f.server.clone();
    let add = |w: &mut VisualTestContext| {
        w.update(|window, cx| server.update(cx, |s, cx| s.focus(window, cx)));
        w.write_to_clipboard(ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(ExternalPaths([path.clone()].into_iter().collect())),
                ClipboardEntry::String(ClipboardString::new(path.display().to_string())),
            ],
        });
        w.simulate_keystrokes("secondary-v");
        w.run_until_parked();
        server.read_with(w, |s, cx| {
            assert!(s.problem.is_none(), "{:?}", s.problem);
            assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft");
            assert_eq!(s.images.len(), 1);
        });
    };
    add(f.w);
    f.assert_visible("attachment-document");
    f.click("remote-remove-image-0");
    f.server.read_with(f.w, |s, _| assert!(s.images.is_empty()));
    add(f.w);
    std::fs::remove_file(&path).unwrap();
    f.assert_visible("attachment-document");
    access.can_upload_files = false;
    f.event(Event::Config(access.clone()));
    f.click("remote-send");
    assert!(f.commands.is_empty());
    f.server.read_with(f.w, |s, _| {
        assert!(s.problem.is_some());
        assert_eq!(s.images.len(), 1);
    });
    access.can_upload_files = true;
    f.event(Event::Config(access));
    f.click("remote-send");
    let Command::Send { text, images, .. } = f.commands.try_recv().unwrap() else {
        panic!("expected a prompt")
    };
    assert_eq!(text, "Remote draft");
    assert_eq!(images.len(), 1);
    assert!(images[0].is_file());
    assert_eq!(images[0].name(), "costs.csv");
    assert_eq!(images[0].byte_count(), b"cost,amount\nfood,42".len());
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn a_late_ack_is_scoped_to_the_submitted_draft(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let server = shell.read_with(w, |s, _| s.server_view().unwrap());
    w.update(|window, cx| {
        server.update(cx, |s, cx| {
            let first = Target::Thread("first".into());
            let other = Target::Thread("other".into());
            s.selected = Some(first);
            s.draft_project = Some("project".into());
            let first = s.draft_key().unwrap();
            s.pending = Some(Pending::Prompt(first.clone(), "sent".into()));
            s.draft
                .update(cx, |d, cx| d.set_value("next thought", window, cx));
            assert!(!s.acknowledge(Some("other"), window, cx));
            assert!(s.pending.is_some());
            assert!(!s.acknowledge(Some("first"), window, cx));
            assert_eq!(s.draft.read(cx).value().as_str(), "next thought");
            s.pending = Some(Pending::Prompt(first.clone(), "next thought".into()));
            s.selected = Some(other);
            s.draft
                .update(cx, |d, cx| d.set_value("my other thread", window, cx));
            assert!(!s.acknowledge(Some("first"), window, cx));
            assert!(!s.drafts.contains_key(&first));
            assert_eq!(s.draft.read(cx).value().as_str(), "my other thread");
            s.disconnect(window, cx);
            assert!(s.confirming_disconnect);
        })
    });
}

#[gpui::test]
fn two_rust_hosts_keep_identical_thread_ids_and_different_grants_separate(cx: &mut TestAppContext) {
    use globe_core::{
        git::Workspace,
        runtime::repositories::{Approval, SharedRepository},
    };
    use globe_engine::{
        archive::Worker,
        engine::{Engine, Space},
        history::Record,
    };
    use t3_host::{Access, Listener, Options, token_digest};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    let git = |args: &[&str]| {
        use globe_core::process::{Leftovers, Limit, capture};
        use std::process::{Command, Stdio};
        let mut git = Command::new("/usr/bin/git");
        git.env_clear()
            .env("HOME", &root)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&project)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = capture(
            &mut git,
            Duration::from_secs(10),
            Limit::Complete(64 * 1024),
            Leftovers::Stop,
            |_| false,
        )
        .unwrap();
        assert!(output.status.success());
    };
    git(&["init", "-b", "main"]);
    #[allow(
        clippy::disallowed_methods,
        reason = "plain file in a disposable private repository"
    )]
    std::fs::write(project.join("notes.txt"), "A server change\n").unwrap();
    git(&["add", "--", "notes.txt"]);
    let space = Space {
        root: project.clone(),
        name: "Workspace".into(),
        symbol: "W".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    };
    let engine = Engine::new(Some(Worker::start(root.join("profile"))));
    engine.set_spaces(vec![space.clone()]);
    let second_repo = root.join("backend");
    std::fs::create_dir(&second_repo).unwrap();
    let backend = |args: &[&str]| {
        git(&[&["-C", second_repo.to_str().unwrap()][..], args].concat());
    };
    backend(&["init", "--template=", "-b", "api"]);
    backend(&["config", "user.name", "Fixture"]);
    backend(&["config", "user.email", "fixture@example.invalid"]);
    backend(&["config", "commit.gpgSign", "false"]);
    #[allow(clippy::disallowed_methods, reason = "disposable Git fixture")]
    let write = |name, contents| std::fs::write(name, contents).unwrap();
    write(
        second_repo.join("notes.txt"),
        "Original server file\n".to_owned(),
    );
    backend(&["add", "notes.txt"]);
    backend(&["commit", "-m", "Initial backend"]);
    write(second_repo.join("notes.txt"), "Backend change\n".to_owned());
    let share = |enabled: bool| {
        let pin = Approval::new(&project, &Workspace::repository(&second_repo).unwrap()).unwrap();
        let grant = enabled.then(|| SharedRepository::new(pin, true));
        write(
            root.join("profile/spaces.json"),
            serde_json::json!({"projects":[{
                "root":project, "profile":{"trackedRepositories":[second_repo],
                "sharedRepositories":grant.into_iter().collect::<Vec<_>>()}
            }]})
            .to_string(),
        );
        globe_testing::make_private(root.join("profile/spaces.json"));
        engine.repositories_changed(&project);
    };
    share(true);
    let mut thread = Record::new(project.clone());
    for turn in 0..12 {
        thread
            .session
            .import_exchange(format!("Question {turn}"), format!("Answer {turn}"));
    }
    let handle = engine.adopt(thread, space.model.clone());
    engine.loaded(&project);
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(920.), px(650.)));
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let join = |w: &mut VisualTestContext, access: Access| {
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let listener = Listener::start(
            engine.test_owner(),
            Options {
                project_id: space.id(),
                token_digest: token_digest(&key).unwrap(),
                access,
            },
        )
        .unwrap();
        let server = shell.read_with(w, |s, _| s.server_view().unwrap());
        w.simulate_input(&format!("http://127.0.0.1:{}", listener.port()));
        click(w, "use-token");
        w.simulate_input(&key);
        click(w, "connect-direct");
        until(&server, w, "a native thread", |s| s.detail.is_some());
        (listener, server)
    };
    let (first, writer) = join(
        w,
        Access {
            operate: true,
            ..Default::default()
        },
    );
    w.simulate_input("This draft belongs here");
    assert!(w.debug_bounds("remote-git").is_none());
    click(w, "remote-thread-actions");
    w.run_until_parked();
    assert!(w.debug_bounds("remote-archive").is_none());
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("Renamed on the Rust host");
    click(w, "remote-rename");
    until(&writer, w, "updated thread title", |s| {
        s.pending.is_none()
            && s.summary()
                .is_some_and(|row| row.title == "Renamed on the Rust host")
    });
    click(w, "remote-thread-actions");
    w.run_until_parked();
    click(w, "remote-organize-0");
    until(&writer, w, "pinned thread", |s| {
        s.pending.is_none()
            && s.summary()
                .is_some_and(|row| row.placement.pinned_at.is_some())
    });
    engine.sync();
    assert!(handle.read(|t| t.record().pinned && t.record().title == "Renamed on the Rust host"));
    click(w, "server-picker");
    w.run_until_parked();
    click(w, "server-add");
    w.run_until_parked();
    let (second, reader) = join(
        w,
        Access {
            files: true,
            ..Default::default()
        },
    );
    assert_ne!(writer.entity_id(), reader.entity_id());
    reader.read_with(w, |s, cx| {
        assert!(!s.can_operate());
        assert!(s.draft.read(cx).value().is_empty());
        assert!(s.credential.read(cx).value().is_empty());
        assert_eq!(s.selected, writer.read(cx).selected);
    });
    assert!(w.debug_bounds("remote-send").is_none());
    assert!(w.debug_bounds("remote-thread-actions").is_none());
    click(w, "remote-git");
    until(&reader, w, "read-only Git status", |s| {
        s.repository.as_ref().is_some_and(|repo| repo.ready())
    });
    assert!(w.debug_bounds("remote-git-file-0").is_some());
    assert!(w.debug_bounds("remote-git-review").is_none());
    click(w, "remote-git-repositories");
    w.run_until_parked();
    click(w, "remote-git-repository-1");
    until(&reader, w, "read-only second checkout", |s| {
        s.repository.as_ref().is_some_and(|r| r.ready())
    });
    assert!(w.debug_bounds("remote-git-file-0").is_some());
    assert!(w.debug_bounds("remote-git-stage-0").is_none());
    assert!(w.debug_bounds("remote-git-review").is_none());
    click(w, "remote-git-done");
    w.run_until_parked();
    click(w, "disconnect");
    w.run_until_parked();
    assert_eq!(
        shell.read_with(w, |s, _| s.server_view()),
        Some(writer.clone())
    );
    click(w, "server-picker");
    w.run_until_parked();
    click(w, "server-add");
    w.run_until_parked();
    let guest = shell.read_with(w, |s, _| s.server_view().unwrap());
    w.simulate_input(&format!("http://127.0.0.1:{}", second.port()));
    click(w, "use-pairing");
    w.simulate_input(&second.issue_guest_code().unwrap());
    click(w, "connect-direct");
    until(&guest, w, "guest on a file-enabled host", |s| {
        s.detail.is_some()
    });
    guest.read_with(w, |s, cx| {
        let config = s.config.as_ref().unwrap();
        assert!(!config.can_operate && !config.can_read_files && !config.can_read_git);
        assert!(s.credential.read(cx).value().is_empty());
    });
    assert!(w.debug_bounds("remote-git").is_none());
    assert!(w.debug_bounds("remote-thread-actions").is_none());
    click(w, "remote-earlier");
    until(&guest, w, "the first messages in the guest's thread", |s| {
        s.detail.as_ref().is_some_and(|thread| {
            thread.history == t3_client::History::Complete && thread.messages.len() == 24
        })
    });
    assert!(w.debug_bounds("remote-earlier").is_none());
    click(w, "server-picker");
    w.run_until_parked();
    click(w, "server-switch-0");
    w.run_until_parked();
    assert_eq!(
        shell.read_with(w, |s, _| s.server_view()),
        Some(writer.clone())
    );
    until(&writer, w, "resumed native thread", |s| s.detail.is_some());
    writer.read_with(w, |s, cx| {
        assert!(s.can_operate());
        assert_eq!(s.draft.read(cx).value().as_str(), "This draft belongs here");
    });
    // Identical thread IDs are scoped by connection. Going back must not
    // grant a guest write access, even after returning to the local window.
    w.simulate_keystrokes("secondary-[");
    until(&guest, w, "guest history", |s| s.detail.is_some());
    assert_eq!(
        shell.read_with(w, |s, _| s.server_view()),
        Some(guest.clone())
    );
    guest.read_with(w, |s, cx| {
        assert!(!s.can_operate());
        assert!(s.draft.read(cx).value().is_empty());
    });
    w.simulate_keystrokes("secondary-]");
    until(&writer, w, "operator history", |s| s.detail.is_some());
    assert_eq!(
        shell.read_with(w, |s, _| s.server_view()),
        Some(writer.clone())
    );
    writer.read_with(w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "This draft belongs here");
    });
    git(&["config", "user.name", "Fixture"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["commit", "-m", "Base"]);
    #[allow(
        clippy::disallowed_methods,
        reason = "plain file in a disposable private repository"
    )]
    std::fs::write(project.join("notes.txt"), "Ready to commit\n").unwrap();
    click(w, "server-picker");
    w.run_until_parked();
    click(w, "server-add");
    w.run_until_parked();
    let (third, committer) = join(
        w,
        Access {
            git_write: true,
            ..Default::default()
        },
    );
    let ready = |s: &Server| s.repository.as_ref().is_some_and(|repo| repo.ready());
    click(w, "remote-git");
    until(&committer, w, "Git status", ready);
    click(w, "remote-git-repositories");
    w.run_until_parked();
    click(w, "remote-git-repository-1");
    until(&committer, w, "Git status in backend", ready);
    click(w, "remote-git-refresh");
    until(&committer, w, "refreshed backend", ready);
    click(w, "remote-git-branches");
    until(&committer, w, "backend branch", |s| {
        s.repository.as_ref().is_some_and(|r| r.has_branch("api"))
    });
    click(w, "remote-git-branches");
    w.run_until_parked();
    click(w, "remote-git-stage-0");
    until(&committer, w, "staged file", ready);
    click(w, "remote-git-unstage-0");
    until(&committer, w, "unstaged file", ready);
    click(w, "remote-git-stage-0");
    until(&committer, w, "restaged file", ready);
    click(w, "remote-git-preview");
    until(&committer, w, "staged patch", |s| {
        s.repository.as_ref().is_some_and(|r| r.previewing())
    });
    assert!(w.debug_bounds("remote-diff-line-0").is_some());
    click(w, "remote-git-message");
    w.simulate_input("Commit reviewed notes");
    w.run_until_parked();
    click(w, "remote-git-commit-staged");
    until(&committer, w, "commit", |s| {
        s.repository.as_ref().is_some_and(|r| r.completed())
    });
    backend(&["diff", "--exit-code", "HEAD", "--", "notes.txt"]);
    git(&["diff", "--exit-code", "--cached"]);
    assert_eq!(
        std::fs::read_to_string(project.join("notes.txt")).unwrap(),
        "Ready to commit\n"
    );
    click(w, "remote-git-repositories");
    w.run_until_parked();
    click(w, "remote-git-repository-0");
    until(&committer, w, "original checkout", ready);
    assert!(w.debug_bounds("remote-git-file-0").is_some());
    click(w, "remote-git-repositories");
    w.run_until_parked();
    click(w, "remote-git-repository-1");
    until(&committer, w, "backend after commit", ready);
    share(false);
    until(&committer, w, "revoked Git access", |s| {
        s.shell
            .as_ref()
            .is_some_and(|shell| shell.git_checkouts(handle.id()).len() == 1)
    });
    assert!(w.debug_bounds("remote-git-review").is_none());
    assert!(w.debug_bounds("remote-git-branches").is_none());
    drop((first, second, third));
    engine.shutdown();
}

#[gpui::test]
fn earlier_history_is_a_read_scoped_to_the_active_thread(cx: &mut TestAppContext) {
    use super::fixture::{Fixture, config, detail};
    use t3_client::{Command, Error, Event, History};
    let mut f = Fixture::new(cx, false);
    let mut guest = config(false);
    guest.can_operate = false;
    f.event(Event::Config(guest));
    assert!(f.w.debug_bounds("remote-earlier").is_none());
    let mut thread = detail();
    thread.history = History::Available;
    f.event(Event::Thread(thread.clone()));
    f.click("remote-earlier");
    assert!(matches!(f.commands.try_recv(), Ok(Command::LoadEarlier(id)) if id=="thread"));
    thread.history = History::Loading;
    f.event(Event::Thread(thread.clone()));
    f.click("remote-earlier");
    assert!(f.commands.is_empty());
    thread.history = History::Failed(Error::Unavailable);
    f.event(Event::Thread(thread));
    f.click("remote-earlier");
    assert!(matches!(f.commands.try_recv(), Ok(Command::LoadEarlier(id)) if id=="thread"));
    f.event(Event::Thread(detail()));
    assert!(f.w.debug_bounds("remote-earlier").is_none());
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft")
    });
}

#[gpui::test]
fn removing_the_selected_git_folder_discards_a_late_status_without_switching_to_the_project(
    cx: &mut TestAppContext,
) {
    use super::fixture::{Fixture, config, listing};
    use t3_client::{Command, Event, GitStatus, TrackedFolder};
    let mut f = Fixture::new(cx, false);
    let mut access = config(false);
    access.can_read_git = true;
    access.can_write_git = true;
    f.event(Event::Config(access));
    let mut view = listing("main");
    let folder = TrackedFolder {
        name: "Extra".into(),
        path: "/server/extra".into(),
        orbit_repository_id: None,
        orbit_git_write: None,
    };
    Arc::make_mut(&mut view.projects[0]).tracked_folders = vec![folder.clone()];
    f.event(Event::Shell(view.clone()));
    f.click("remote-git");
    let Command::GitStatus(base) = f.commands.try_recv().unwrap() else {
        panic!("project")
    };
    f.event(Event::GitStatus {
        checkout: base.clone(),
        result: Ok(GitStatus::fixture(base)),
    });
    f.click("remote-git-repositories");
    f.click("remote-git-repository-1");
    let Command::GitStatus(extra) = f.commands.try_recv().unwrap() else {
        panic!("second checkout")
    };
    assert_eq!(extra.cwd, folder.path);
    f.event(Event::Shell(listing("main")));
    f.event(Event::GitStatus {
        checkout: extra.clone(),
        result: Ok(GitStatus::fixture(extra)),
    });
    assert!(f.w.debug_bounds("remote-git-file-0").is_none());
    assert!(f.w.debug_bounds("remote-git-review").is_none());
    assert!(f.commands.is_empty());
    f.click("remote-git-repositories");
    f.click("remote-git-repository-0");
    assert!(matches!(f.commands.try_recv(), Ok(Command::GitStatus(c)) if c.cwd=="/server/project"));
    Arc::make_mut(&mut view.projects[0])
        .tracked_folders
        .push(folder);
    assert_eq!(view.git_checkouts("thread").len(), 1);
    Arc::make_mut(&mut view.projects[0]).tracked_folders.pop();
    Arc::make_mut(&mut view.threads[0]).worktree_path = Some("/server/worktree".into());
    let options = view.git_checkouts("thread");
    assert_eq!(options.len(), 1);
    assert_eq!(options[0].cwd, "/server/worktree");
}

#[gpui::test]
fn branch_browser_keeps_the_checked_out_branch_and_draft_intact(cx: &mut TestAppContext) {
    use super::fixture::{Fixture, config};
    use t3_client::{Command, Event, GitRef, GitStatus, RefPage};
    let mut f = Fixture::new(cx, false);
    let mut access = config(false);
    access.can_read_git = true;
    f.event(Event::Config(access));
    f.click("remote-git");
    let Command::GitStatus(checkout) = f.commands.try_recv().unwrap() else {
        panic!("status")
    };
    f.event(Event::GitStatus {
        checkout: checkout.clone(),
        result: Ok(GitStatus::fixture(checkout)),
    });
    f.click("remote-git-branches");
    let page = |name: &str, next_cursor| {
        Ok(std::sync::Arc::new(RefPage {
            is_repo: true,
            total_count: 2,
            refs: vec![GitRef {
                name: name.into(),
                current: name == "main",
                is_default: name == "main",
                is_remote: false,
            }],
            next_cursor,
        }))
    };
    let Command::ListRefs(first) = f.commands.try_recv().unwrap() else {
        panic!("first page")
    };
    assert_eq!(first.cursor, 0);
    f.event(Event::Refs {
        request: first.clone(),
        result: page("main", Some(1)),
    });
    f.click("remote-refs-next");
    let Command::ListRefs(next) = f.commands.try_recv().unwrap() else {
        panic!("next page")
    };
    assert_eq!(next.cursor, 1);
    f.event(Event::Refs {
        request: next,
        result: page("new", None),
    });
    f.click("remote-refs-prev");
    let Command::ListRefs(back) = f.commands.try_recv().unwrap() else {
        panic!("previous page")
    };
    assert_eq!(back, first);
    f.event(Event::Refs {
        request: back,
        result: page("main", Some(1)),
    });
    f.click("remote-refs-query");
    f.replace("new");
    f.click("remote-refs-search");
    let Command::ListRefs(search) = f.commands.try_recv().unwrap() else {
        panic!("search")
    };
    assert_eq!(search.query, "new");
    f.event(Event::Refs {
        request: search,
        result: page("new", None),
    });
    f.assert_visible("remote-ref-0");
    f.click("remote-git-branches");
    f.assert_visible("remote-git-file-0");
    f.click("remote-git-done");
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.checkout().unwrap().branch.as_deref(), Some("main"));
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft");
    });
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn a_server_commit_requires_review_and_never_replays_after_link_loss(cx: &mut TestAppContext) {
    use super::fixture::{Fixture, config};
    use t3_client::{Command, Error, Event, GitStatus};
    let mut f = Fixture::new(cx, false);
    let mut access = config(false);
    access.can_operate = false;
    access.can_read_git = true;
    access.can_write_git = true;
    f.event(Event::Config(access));
    f.click("remote-git");
    let Command::GitStatus(checkout) = f.commands.try_recv().unwrap() else {
        panic!("expected Git status");
    };
    let status = GitStatus::fixture(checkout.clone());
    f.event(Event::GitStatus {
        checkout,
        result: Ok(status.clone()),
    });
    f.click("remote-git-select-0");
    f.click("remote-git-message");
    f.replace("Document the fix");
    f.click("remote-git-review");
    assert!(f.commands.is_empty());
    f.click("remote-git-back");
    f.click("remote-git-review");
    f.click("remote-git-confirm");
    assert!(
        matches!(f.commands.try_recv(), Ok(Command::Commit { status: submitted, paths, message })
        if std::sync::Arc::ptr_eq(&submitted, &status) && paths == ["notes.txt"] && message == "Document the fix")
    );
    f.event(Event::Disconnected(Error::Closed));
    f.assert_visible("server-delivery-uncertain");
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft");
        assert!(!s.git_pending());
    });
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn reconnect_reopens_only_the_read_and_preserves_uncertain_input(cx: &mut TestAppContext) {
    use t3_client::{Command, Connection, Error, Event};
    let (server, w, _) = checkpoint(cx);
    let (client, commands) = Connection::fixture();
    w.update(|window, cx| {
        server.update(cx, |s, cx| {
            s.pending = Some(Pending::Prompt(
                super::drafts::Key {
                    project: "project".into(),
                    thread: Some("thread".into()),
                },
                s.draft.read(cx).value(),
            ));
            s.receive(Event::Disconnected(Error::Closed), window, cx);
            s.reconnecting = true;
            s.link = Some(super::Link {
                client,
                _reader: gpui::Task::ready(()),
            });
            s.receive(Event::Shell(t3_client::Shell::default()), window, cx);
            assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft");
            assert!(s.pending.is_none());
        })
    });
    w.run_until_parked();
    assert!(matches!(commands.try_recv(), Ok(Command::Open(id)) if id == "thread"));
    assert!(commands.is_empty());
    assert!(w.debug_bounds("server-delivery-uncertain").is_some());
    click(w, "dismiss-delivery-warning");
    w.run_until_parked();
    assert!(w.debug_bounds("server-delivery-uncertain").is_none());
    assert!(commands.is_empty());
}

fn checkpoint(cx: &mut TestAppContext) -> (Entity<Server>, &mut VisualTestContext, DiffRequest) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(840.), px(560.)));
    w.simulate_input("Local draft");
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let server = shell.read_with(w, |s, _| s.server_view().unwrap());
    let request = DiffRequest {
        request_id: uuid::Uuid::new_v4(),
        thread_id: "thread".into(),
        from_turn_count: 1,
        to_turn_count: 2,
        ignore_whitespace: false,
    };
    w.update(|window, cx| {
        server.update(cx, |s, cx| {
            s.config = Some(t3_client::Config {
                environment_id: "fixture".into(),
                label: "Fixture".into(),
                server_version: "test".into(),
                can_operate: false,
                can_read_files: false,
                can_write_files: false,
                can_read_git: false,
                can_read_issues: false,
                can_edit_issues: false,
                can_write_git: false,
                can_upload_images: false,
                can_upload_files: false,
                can_upload_answers: false,
                can_use_terminal: false,
                threads: Default::default(),
                providers: vec![],
            });
            s.shell = Some(t3_client::Shell::default());
            s.selected = Some(Target::Thread(request.thread_id.clone()));
            s.detail = Some(t3_client::Thread {
                id: request.thread_id.clone(),
                history: Default::default(),
                sessions: Default::default(),
                queue: vec![],
                messages: vec![],
                activity: vec![],
                checkpoints: (1..=2)
                    .map(|turn| {
                        Arc::new(t3_client::Checkpoint {
                            id: format!("orbit:thread:checkpoint-scope:{turn}"),
                            thread_id: request.thread_id.clone(),
                            app_run_ordinal: Some(turn),
                            status: "ready".into(),
                            conversation_only: false,
                        })
                    })
                    .collect(),
                approvals: vec![],
                questions: vec![],
            });
            s.draft
                .update(cx, |d, cx| d.set_value("Remote draft", window, cx));
            s.panel = Panel::Changes(request.clone(), Loaded::Waiting);
            s.focus(window, cx);
            cx.notify();
        })
    });
    w.run_until_parked();
    (server, w, request)
}

fn deliver_patch(
    server: &Entity<Server>,
    w: &mut VisualTestContext,
    request: &DiffRequest,
    diff: String,
    repositories: Vec<RepositoryDiff>,
) {
    let body = TurnDiff {
        thread_id: request.thread_id.clone(),
        from_turn_count: request.from_turn_count,
        to_turn_count: request.to_turn_count,
        diff,
        repositories,
    };
    server.update(w, |s, cx| {
        s.receive_diff(request.clone(), Ok(Arc::new(body)), cx)
    });
    w.run_until_parked();
}

fn check_match(server: &Entity<Server>, w: &mut VisualTestContext, status: &str, expected: &str) {
    w.run_until_parked();
    server.read_with(w, |s, cx| {
        let Panel::Changes(_, loaded) = &s.panel else {
            panic!("Expected changes")
        };
        let finder = loaded.finder().unwrap().read(cx);
        assert_eq!(finder.status(), status);
        let marks = finder.marks();
        let hit = marks.current().unwrap();
        assert_eq!(&hit.text[hit.range.clone()], expected);
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft");
        assert!(s.pending.is_none());
    });
    let lines = w.debug_bounds("remote-diff-lines").unwrap();
    let hit = w.debug_bounds("remote-diff-match").unwrap();
    assert!(hit.size.width > px(0.) && lines.contains(&hit.center()));
    assert!(hit.left() >= lines.left() && hit.right() <= lines.right());
}

#[gpui::test]
fn find_visits_remote_repositories_and_keeps_long_line_matches_visible(cx: &mut TestAppContext) {
    let (server, w, request) = checkpoint(cx);
    let root = format!("+Needle needle\r\n{}+\u{202e}\n", " context\n".repeat(120));
    let long = format!("+{}NEEDLE\n", "x".repeat(3000));
    deliver_patch(
        &server,
        w,
        &request,
        root.clone(),
        vec![
            RepositoryDiff {
                name: "First".into(),
                diff: long.clone(),
            },
            RepositoryDiff {
                name: "Second".into(),
                diff: "-NeEdLe\n".into(),
            },
        ],
    );
    click(w, "remote-find-diff");
    w.run_until_parked();
    w.simulate_input("needle");
    check_match(&server, w, "1 of 4", "Needle");
    w.simulate_keystrokes("enter");
    check_match(&server, w, "2 of 4", "needle");
    w.simulate_keystrokes("secondary-g");
    check_match(&server, w, "3 of 4", "NEEDLE");
    w.simulate_keystrokes("shift-enter");
    check_match(&server, w, "2 of 4", "needle");
    w.simulate_keystrokes("secondary-shift-g shift-enter");
    check_match(&server, w, "4 of 4", "NeEdLe");
    w.simulate_keystrokes("secondary-f");
    w.simulate_input("u{202e}");
    check_match(&server, w, "1 of 1", "u{202e}");
    click(w, "copy-remote-patch");
    w.run_until_parked();
    assert_eq!(
        w.read_from_clipboard().unwrap().text().unwrap(),
        format!("{root}# First\n{long}# Second\n-NeEdLe\n")
    );
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("diff-find-bar").is_none());
    assert!(w.debug_bounds("remote-diff-match").is_none());
    w.simulate_keystrokes("secondary-f");
    w.run_until_parked();
    w.simulate_input("second");
    check_match(&server, w, "1 of 1", "Second");
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Local draft")
    );
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    assert!(w.debug_bounds("remote-find-diff").is_some());
    assert!(w.debug_bounds("diff-find-bar").is_none());
    assert!(w.debug_bounds("remote-diff-match").is_none());
}

#[gpui::test]
fn split_changes_keep_remote_matches_in_their_columns_across_repositories(cx: &mut TestAppContext) {
    let (server, w, request) = checkpoint(cx);
    let root = concat!(
        "diff --git a/root b/root\r\n--- a/root\r\n+++ b/root\r\n",
        "@@ -1,3 +1,2 @@\r\n needle\r\n--- Needle\r\n-gone\r\n+++ NEEDLE\r\n",
    );
    let first = format!(
        "diff --git a/one b/one\n--- a/one\n+++ b/one\n@@ -1,80 +1,80 @@\n{}{}",
        "-old\n".repeat(80),
        "+new\n".repeat(80),
    );
    let second = format!(
        "diff --git a/two b/two\n--- a/two\n+++ b/two\n@@ -1,61 +1,61 @@\n-old\n+{}nEEdle\n{}",
        "x".repeat(3000),
        " tail\n".repeat(60),
    );
    let original = format!("{root}# First\n{first}# Second\n{second}");
    deliver_patch(
        &server,
        w,
        &request,
        root.into(),
        vec![
            RepositoryDiff {
                name: "First".into(),
                diff: first,
            },
            RepositoryDiff {
                name: "Second".into(),
                diff: second,
            },
        ],
    );
    assert!(w.debug_bounds("remote-diff-before").is_none());
    w.simulate_keystrokes("secondary-f");
    w.run_until_parked();
    w.simulate_input("needle");
    check_match(&server, w, "1 of 4", "needle");
    click(w, "remote-diff-layout");
    check_match(&server, w, "1 of 4", "needle");
    let before = w.debug_bounds("remote-diff-before").unwrap();
    let after = w.debug_bounds("remote-diff-after").unwrap();
    assert!((before.size.width - after.size.width).abs() <= px(1.));
    assert!(before.right() <= after.left());
    let lines = w.debug_bounds("remote-diff-lines").unwrap();
    for header in [
        "remote-diff-line-1",
        "remote-diff-line-3",
        "remote-diff-line-8",
    ] {
        assert_eq!(w.debug_bounds(header).unwrap().size.width, lines.size.width);
    }
    let old = w.debug_bounds("remote-diff-line-5").unwrap();
    let new = w.debug_bounds("remote-diff-line-7").unwrap();
    assert_eq!(old.top(), new.top());
    assert!(old.right() <= new.left());
    w.simulate_keystrokes("enter");
    check_match(&server, w, "2 of 4", "Needle");
    assert!(old.contains(&w.debug_bounds("remote-diff-match").unwrap().center()));
    w.simulate_keystrokes("enter");
    check_match(&server, w, "3 of 4", "NEEDLE");
    assert!(new.contains(&w.debug_bounds("remote-diff-match").unwrap().center()));
    w.simulate_resize(size(px(640.), px(460.)));
    w.run_until_parked();
    w.simulate_keystrokes("enter");
    check_match(&server, w, "4 of 4", "nEEdle");
    let after = w.debug_bounds("remote-diff-after").unwrap();
    let hit = w.debug_bounds("remote-diff-match").unwrap();
    assert!(hit.left() >= after.left() && hit.right() <= after.right());
    click(w, "copy-remote-patch");
    assert_eq!(w.read_from_clipboard().unwrap().text().unwrap(), original);
    click(w, "remote-diff-layout");
    check_match(&server, w, "4 of 4", "nEEdle");
    assert!(w.debug_bounds("remote-diff-after").is_none());
    w.simulate_keystrokes("shift-enter");
    check_match(&server, w, "3 of 4", "NEEDLE");
}

#[gpui::test]
fn changing_remote_layout_keeps_the_visible_lines_after_search_closes(cx: &mut TestAppContext) {
    let (server, w, request) = checkpoint(cx);
    let patch = format!(
        "@@ -1,110 +1,110 @@\n{}{}{} marker\n{}",
        "-old\n".repeat(40),
        "+new\n".repeat(40),
        " context\n".repeat(20),
        " tail\n".repeat(49),
    );
    deliver_patch(&server, w, &request, patch, vec![]);
    click(w, "remote-find-diff");
    w.run_until_parked();
    w.simulate_input("marker");
    check_match(&server, w, "1 of 1", "marker");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    for _ in 0..2 {
        click(w, "remote-diff-layout");
        w.run_until_parked();
        let marker = w.debug_bounds("remote-diff-line-101").unwrap();
        assert!(
            w.debug_bounds("remote-diff-lines")
                .unwrap()
                .contains(&marker.center())
        );
        assert!(w.debug_bounds("diff-find-bar").is_none());
    }
}

#[gpui::test]
fn a_stale_checkpoint_closes_its_patch_and_rejects_a_late_reply(cx: &mut TestAppContext) {
    let (server, w, request) = checkpoint(cx);
    let mut thread = server.read_with(w, |s, _| s.detail.clone().unwrap());
    deliver_patch(&server, w, &request, "+removed".into(), vec![]);
    click(w, "remote-find-diff");
    w.run_until_parked();
    assert!(w.debug_bounds("diff-find-bar").is_some());

    let update = |w: &mut VisualTestContext, thread: &t3_client::Thread| {
        w.update(|window, cx| {
            server.update(cx, |s, cx| {
                s.receive(t3_client::Event::Thread(thread.clone()), window, cx)
            });
        });
        w.run_until_parked();
    };
    update(w, &thread);
    assert!(w.debug_bounds("copy-remote-patch").is_some());
    Arc::make_mut(&mut thread.checkpoints[1]).status = "stale".into();
    update(w, &thread);
    for id in ["copy-remote-patch", "remote-diff-line-0", "diff-find-bar"] {
        assert!(w.debug_bounds(id).is_none(), "{id}");
    }

    // A replacement turn can have exactly the same number and options.
    let latest = Arc::make_mut(&mut thread.checkpoints[1]);
    latest.status = "ready".into();
    latest.id = "replacement".into();
    update(w, &thread);
    let next = DiffRequest {
        request_id: uuid::Uuid::new_v4(),
        ..request.clone()
    };
    server.update(w, |s, _| {
        s.panel = Panel::Changes(next.clone(), Loaded::Waiting)
    });
    deliver_patch(&server, w, &request, "+late".into(), vec![]);
    assert!(w.debug_bounds("copy-remote-patch").is_none());
    deliver_patch(&server, w, &next, "+replacement".into(), vec![]);
    assert!(w.debug_bounds("copy-remote-patch").is_some());
    Arc::make_mut(&mut thread.checkpoints[0]).id = "changed-base".into();
    update(w, &thread);
    assert!(w.debug_bounds("copy-remote-patch").is_none());
}

#[gpui::test]
fn remote_find_drops_stale_results_and_searches_only_the_displayed_prefix(cx: &mut TestAppContext) {
    let (server, w, request) = checkpoint(cx);
    deliver_patch(&server, w, &request, "+old".into(), vec![]);
    w.simulate_keystrokes("secondary-f");
    w.run_until_parked();
    w.simulate_input("old");
    check_match(&server, w, "1 of 1", "old");
    let next = DiffRequest {
        ignore_whitespace: true,
        ..request.clone()
    };
    server.update(w, |s, cx| {
        s.panel = Panel::Changes(next.clone(), Loaded::Waiting);
        cx.notify();
    });
    deliver_patch(&server, w, &request, "+late".into(), vec![]);
    w.simulate_keystrokes("secondary-f");
    w.run_until_parked();
    assert!(w.debug_bounds("remote-find-diff").is_none());
    assert!(w.debug_bounds("diff-find-bar").is_none());
    assert!(w.debug_bounds("remote-diff-match").is_none());
    deliver_patch(
        &server,
        w,
        &next,
        format!("+new{}☃hidden", "x".repeat(4091)),
        vec![],
    );
    click(w, "remote-find-diff");
    w.run_until_parked();
    w.simulate_input("hidden");
    w.run_until_parked();
    server.read_with(w, |s, cx| {
        let Panel::Changes(_, loaded) = &s.panel else {
            panic!("Expected changes")
        };
        assert_eq!(
            loaded.finder().unwrap().read(cx).status(),
            "No matches · Partial"
        );
    });
    w.simulate_keystrokes("secondary-f");
    w.simulate_input("new");
    check_match(&server, w, "1 of 1 · Partial", "new");
    click(w, "remote-conversation");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-f");
    w.run_until_parked();
    assert!(w.debug_bounds("diff-find-bar").is_none());
    assert!(w.debug_bounds("remote-diff-match").is_none());
}

pub(super) fn until(
    server: &Entity<Server>,
    w: &mut VisualTestContext,
    what: &str,
    ready: impl Fn(&Server) -> bool,
) {
    until_with_context(server, w, what, |server, _| ready(server));
}

fn until_with_context(
    server: &Entity<Server>,
    w: &mut VisualTestContext,
    what: &str,
    ready: impl Fn(&Server, &gpui::App) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        w.executor().advance_clock(Duration::from_millis(25));
        w.run_until_parked();
        if server.read_with(w, |s, cx| {
            assert!(s.problem.is_none(), "{what}: {:?}", s.problem);
            ready(s, cx)
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "No {what} from the disposable server"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[gpui::test]
#[ignore = "runs the isolated Replay server in scripts/verify-replay.sh"]
fn replay_through_the_native_window(cx: &mut TestAppContext) {
    let endpoint = env::var("T3_NATIVE_ENDPOINT").expect("loopback test server");
    assert!(
        endpoint
            .strip_prefix("http://127.0.0.1:")
            .is_some_and(|s| s.parse::<u16>().is_ok())
    );
    let secret = env::var("T3_NATIVE_TOKEN").expect("test bearer");
    let project = env::var("T3_NATIVE_REPLAY_PROJECT_ID").expect("test project");
    let changes = env::var("T3_NATIVE_CHANGES_ID").expect("thread with the checkpoint edit");
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1180.), px(800.)));
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let server = shell.read_with(w, |s, _| s.server_view().unwrap());
    w.simulate_input(&endpoint);
    click(w, "use-token");
    w.simulate_input(&secret);
    click(w, "connect-direct");
    until(&server, w, "projects and provider list", |s| {
        s.shell.is_some() && s.config.is_some()
    });
    let project_index = server.read_with(w, |s, _| {
        let c = s.config.as_ref().unwrap();
        assert!(c.can_operate);
        assert!(c.providers.iter().any(|p| p.instance_id == "devReplay"
            && p.driver == "acpRegistry"
            && p.installed
            && p.enabled));
        let project_index = s
            .shell
            .as_ref()
            .unwrap()
            .projects
            .iter()
            .filter(|p| p.archived_at.is_none())
            .position(|p| p.id == project)
            .expect("fixture project");
        assert!(
            s.models()
                .any(|(_, m)| m.instance_id == "devReplay" && m.model == "multi-turn")
        );
        project_index
    });
    let press = |w: &mut VisualTestContext, id: String| {
        let bounds = w
            .debug_bounds(Box::leak(id.clone().into_boxed_str()))
            .unwrap_or_else(|| panic!("Missing {id}"));
        w.simulate_click(bounds.center(), Modifiers::default());
        w.run_until_parked();
    };
    let index = server.read_with(w, |s, _| {
        s.filtered
            .iter()
            .position(|thread| thread.id == changes)
            .expect("changes probe")
    });
    press(w, format!("connected-thread-{index}"));
    until(&server, w, "edited thread", |s| {
        s.detail
            .as_ref()
            .is_some_and(|t| t.id == changes && t.reviewable_turns().contains(&2))
    });
    w.simulate_input("Keep this remote draft");
    click(w, "remote-changes");
    until(&server, w, "edited README patch", |s| {
        matches!(&s.panel, Panel::Changes(request, Loaded::Ready(_))
            if request.thread_id == changes && request.from_turn_count == 1 && request.to_turn_count == 2)
    });
    w.simulate_keystrokes("secondary-f");
    w.run_until_parked();
    assert!(w.debug_bounds("diff-find-bar").is_some());
    w.simulate_input("Globe checkpoint proof");
    until_with_context(&server, w, "checkpoint search result", |s, cx| {
        matches!(&s.panel, Panel::Changes(_, loaded) if loaded.finder().is_some_and(|f|
            f.read(cx).marks().current().is_some_and(|hit| hit.text == "+Globe checkpoint proof")))
    });
    assert!(w.debug_bounds("remote-diff-match").is_some());
    w.simulate_keystrokes("enter escape");
    w.run_until_parked();
    assert!(w.debug_bounds("diff-find-bar").is_none());
    assert!(w.debug_bounds("remote-diff-match").is_none());
    server.read_with(w, |s, cx| {
        assert!(s.pending.is_none());
        assert_eq!(s.draft.read(cx).value().as_str(), "Keep this remote draft");
    });
    click(w, "new-connected-thread");
    w.run_until_parked();
    press(w, format!("remote-project-{project_index}"));
    click(w, "remote-worktree");
    server.read_with(w, |s, _| {
        assert_eq!(s.workspace, t3_client::Workspace::Worktree)
    });
    click(w, "pick-server-model");
    w.run_until_parked();
    click(w, "refresh-server-models");
    until(&server, w, "available server models", |s| {
        !s.catalog.refreshing
    });
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    click(w, "pick-server-model");
    w.run_until_parked();
    w.simulate_input("multi-turn");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    server.read_with(w, |s, _| {
        assert!(matches!(&s.selected,Some(Target::New(id)) if *id==project));
        let model = s.model.as_ref().unwrap();
        assert_eq!(
            (&*model.instance_id, &*model.model),
            ("devReplay", "multi-turn")
        );
    });
    click(w, "remote-plan");
    w.run_until_parked();
    server.read_with(w, |s, _| assert!(s.plan));
    // A cold catalog can temporarily stop listing a model. Neither a button
    // nor Enter may send this draft to an implicit replacement.
    w.simulate_input("Wait for the selected model");
    let providers = server.update(w, |s, cx| {
        let providers = s.config.as_ref().unwrap().providers.clone();
        s.updated_models(Ok(vec![]), cx);
        cx.notify();
        providers
    });
    w.run_until_parked();
    assert!(w.debug_bounds("server-model-unavailable").is_some());
    click(w, "remote-send");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    server.update(w, |s, cx| {
        assert!(s.pending.is_none());
        assert!(s.unavailable_model());
        assert_eq!(
            s.draft.read(cx).value().as_str(),
            "Wait for the selected model"
        );
        assert_eq!(s.model.as_ref().unwrap().model, "multi-turn");
        s.updated_models(Ok(providers), cx);
        assert!(!s.unavailable_model());
        cx.notify();
    });
    w.simulate_keystrokes("secondary-a backspace");
    w.run_until_parked();
    assert!(w.debug_bounds("server-model-unavailable").is_none());
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(18, 12, image::Rgb([50, 110, 170]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let photo = gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.into_inner());
    w.write_to_clipboard(gpui::ClipboardItem::new_image(&photo));
    w.simulate_keystrokes("secondary-v");
    until(&server, w, "local image preview", |s| {
        s.images.len() == 1 && s.preparing.is_none()
    });
    w.simulate_input("Inspect the project through Replay");
    click(w, "remote-send");
    until(&server, w, "first delivered turn", |s| {
        s.pending.is_none()
            && s.detail.as_ref().is_some_and(|t| {
                t.messages
                    .iter()
                    .any(|m| m.role == "assistant" && !m.streaming && !m.text.is_empty())
            })
            && s.summary().is_some_and(|t| t.active_run_id.is_none())
    });
    server.read_with(w, |s, _| {
        let t = s.summary().expect("launched thread");
        assert_eq!(t.interaction_mode, "plan");
        assert!(s.images.is_empty());
        let message = s
            .detail
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.role == "user")
            .unwrap();
        assert_eq!(message.attachments.len(), 1);
        assert_eq!(message.attachments[0].mime_type, "image/png");
        assert!(
            t.worktree_path.is_some(),
            "server must prepare a separate checkout"
        );
        assert!(t.branch.is_some());
    });
    w.simulate_resize(size(px(712.), px(520.)));
    w.run_until_parked();
    server.read_with(w, |s, cx| assert!(s.draft.read(cx).value().is_empty()));
    w.simulate_input("Follow up on the same replay");
    w.simulate_keystrokes("enter");
    until(&server, w, "second delivered turn", |s| {
        s.pending.is_none()
            && s.detail.as_ref().is_some_and(|t| {
                t.messages.iter().filter(|m| m.role == "user").count() == 2
                    && t.messages
                        .iter()
                        .filter(|m| m.role == "assistant" && !m.streaming)
                        .count()
                        >= 2
            })
    });
    server.read_with(w, |s, cx| {
        assert!(
            s.draft.read(cx).value().is_empty(),
            "Enter left a copy of the delivered prompt in the composer"
        );
    });
    until(&server, w, "two server checkpoints and activity", |s| {
        s.detail.as_ref().is_some_and(|thread| {
            let turns = thread.reviewable_turns();
            turns.contains(&1) && turns.contains(&2) && !thread.activity.is_empty()
        })
    });
    click(w, "remote-activity");
    w.run_until_parked();
    server.read_with(w, |s, _| {
        assert!(matches!(s.panel, super::inspect::Panel::Activity(_)))
    });
    click(w, "remote-files");
    w.run_until_parked();
    w.simulate_input("README");
    w.simulate_keystrokes("enter");
    until(&server, w, "worktree file search", |s| {
        matches!(&s.panel,super::inspect::Panel::Files(browser)
            if matches!(browser.ready(),Some(t3_client::Files::List{paths,..})
                if paths.first().map(String::as_str) == Some("README.md")))
    });
    click(w, "remote-file-0");
    until(&server, w, "worktree preview", |s| {
        matches!(&s.panel,super::inspect::Panel::Files(browser)
            if matches!(browser.ready(),Some(t3_client::Files::Text(file))
                if file.path=="README.md" && file.line(0).is_some_and(|line|line.starts_with('#'))))
    });
    click(w, "remote-file-copy");
    w.run_until_parked();
    assert!(
        w.read_from_clipboard()
            .unwrap()
            .text()
            .unwrap()
            .starts_with('#')
    );
    click(w, "remote-changes");
    until(&server, w, "second turn diff", |s| {
        matches!(&s.panel, super::inspect::Panel::Changes(request, super::inspect::Loaded::Ready(_))
            if request.from_turn_count == 1 && request.to_turn_count == 2)
    });
    click(w, "remote-previous");
    until(&server, w, "previous turn diff", |s| {
        matches!(&s.panel, super::inspect::Panel::Changes(request, super::inspect::Loaded::Ready(_))
            if request.from_turn_count == 0 && request.to_turn_count == 1)
    });
    // The server PTY must actually run the command. The echoed input alone
    // does not contain the expected marker.
    w.simulate_resize(size(px(1100.), px(740.)));
    w.run_until_parked();
    click(w, "remote-terminal");
    w.run_until_parked();
    click(w, "remote-terminal-open");
    until_with_context(&server, w, "server shell prompt", |s, cx| {
        s.terminal_text(cx)
            .is_some_and(|text| !text.trim().is_empty())
    });
    assert!(w.debug_bounds("remote-terminal-grid").is_some());
    w.simulate_input("echo globe-ui-$((40+2))");
    w.simulate_keystrokes("enter");
    until_with_context(&server, w, "shell output", |s, cx| {
        s.terminal_text(cx)
            .is_some_and(|text| text.contains("globe-ui-42"))
    });
    click(w, "remote-terminal-close");
    until(&server, w, "terminal close", |s| s.terminals.is_empty());
    click(w, "remote-conversation");
    w.run_until_parked();
    server.read_with(w, |s, _| {
        assert!(matches!(s.panel, super::inspect::Panel::Conversation))
    });
    click(w, "back-to-local");
    w.run_until_parked();
    assert!(w.debug_bounds("composer").is_some());
}

#[gpui::test]
fn connected_thread_controls_follow_permissions_and_keep_drafts_across_archive(
    cx: &mut TestAppContext,
) {
    use super::fixture::{Fixture, config, listing};
    use t3_client::{Command, Event, ThreadChange};
    let mut f = Fixture::new(cx, true);
    let mut permissions = config(false);
    permissions.threads.rename = true;
    permissions.threads.archive = true;
    permissions.threads.pinning = true;
    permissions.can_operate = false;
    f.event(Event::Config(permissions.clone()));
    f.assert_visible("remote-archive-list");
    assert!(f.w.debug_bounds("remote-thread-actions").is_none());
    f.click("remote-archive-list");
    assert!(matches!(f.commands.try_recv(), Ok(Command::ReadArchive)));
    let mut archived = listing("main");
    Arc::make_mut(&mut archived.threads[0])
        .placement
        .archived_at = Some("2026-07-08T20:00:00Z".into());
    f.event(Event::Archive(Ok(archived.clone())));
    assert!(f.w.debug_bounds("remote-restore-0").is_none());
    f.click("remote-archive-close");
    permissions.can_operate = true;
    f.event(Event::Config(permissions));
    f.click("remote-thread-actions");
    f.replace("A clearer title");
    f.click("remote-rename");
    assert!(
        matches!(f.commands.try_recv(), Ok(Command::Manage{thread, change: ThreadChange::Rename(title)})
        if thread.id=="thread" && title=="A clearer title")
    );
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });
    f.click("remote-thread-actions");
    f.click("remote-archive");
    assert!(f.commands.is_empty());
    f.click("remote-archive-confirm");
    assert!(
        matches!(f.commands.try_recv(), Ok(Command::Manage{thread,change:ThreadChange::Archive}) if thread.id=="thread")
    );
    f.event(Event::Shell(t3_client::Shell::default()));
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });
    assert!(matches!(f.commands.try_recv(), Ok(Command::Close)));
    f.click("remote-archive-list");
    assert!(matches!(f.commands.try_recv(), Ok(Command::ReadArchive)));
    f.event(Event::Archive(Ok(archived)));
    f.click("remote-restore-0");
    assert!(
        matches!(f.commands.try_recv(), Ok(Command::Manage{thread,change:ThreadChange::Unarchive}) if thread.id=="thread")
    );
    f.event(Event::Shell(listing("main")));
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });
    assert!(matches!(f.commands.try_recv(),Ok(Command::Open(id)) if id=="thread"));
    assert!(f.commands.is_empty());
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft")
    });
}

fn open_drafts<'a>(
    cx: &'a mut TestAppContext,
    profile: &std::path::Path,
    environment: &str,
    project: &str,
    operate: bool,
) -> super::fixture::Fixture<'a> {
    use super::fixture::{Fixture, config, detail, listing};
    use t3_client::{Command, Connection, Event};
    let (root, w) = cx.add_window_view(crate::root);
    let shell = root.read_with(w, |root, _| {
        root.view()
            .clone()
            .downcast::<crate::shell::Shell>()
            .unwrap()
    });
    shell.update(w, |s, _| s.preferences = Some(profile.join("spaces.json")));
    w.update(|window, _| window.activate_window());
    w.simulate_resize(size(px(920.), px(640.)));
    w.run_until_parked();
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let server = shell.read_with(w, |s, _| s.server_view().unwrap());
    let (client, commands) = Connection::fixture();
    let mut access = config(false);
    access.environment_id = environment.into();
    access.can_operate = operate;
    let mut rows = listing("main");
    Arc::make_mut(&mut rows.projects[0]).id = project.into();
    Arc::make_mut(&mut rows.threads[0]).project_id = project.into();
    w.update(|window, cx| {
        server.update(cx, |s, cx| {
            s.link = Some(super::Link {
                client,
                _reader: gpui::Task::ready(()),
            });
            s.receive(Event::Config(access), window, cx);
            assert!(s.draft.read(cx).value().is_empty());
            s.receive(Event::Shell(rows), window, cx);
            s.receive(Event::Thread(detail()), window, cx);
        });
    });
    w.run_until_parked();
    assert!(matches!(commands.try_recv(), Ok(Command::Open(id)) if id == "thread"));
    assert!(commands.is_empty());
    Fixture {
        server,
        w,
        commands,
    }
}

fn close_drafts(f: super::fixture::Fixture<'_>) {
    drop(f.server);
    f.w.update(|window, _| window.remove_window());
    f.w.run_until_parked();
}

fn allow_draft_files(f: &mut super::fixture::Fixture<'_>) {
    let mut access = super::fixture::config(false);
    access.can_upload_images = true;
    access.can_upload_files = true;
    f.event(t3_client::Event::Config(access));
}

fn paste_draft_file(f: &mut super::fixture::Fixture<'_>, path: &std::path::Path) {
    f.w.write_to_clipboard(gpui::ClipboardItem {
        entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            [path.to_owned()].into_iter().collect(),
        ))],
    });
    f.w.simulate_keystrokes("secondary-v");
    f.w.run_until_parked();
}

#[gpui::test]
fn connected_drafts_restore_a_private_attachment_only_after_review(cx: &mut TestAppContext) {
    use t3_client::{Command, Event};
    cx.update(crate::initialize);
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("notes.txt");
    std::fs::write(&path, "Original notes").unwrap();
    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    paste_draft_file(&mut f, &path);
    f.assert_visible("attachment-document");
    close_drafts(f);
    let saved = std::fs::read_to_string(saved_drafts(profile.path())).unwrap();
    assert!(saved.contains("Original notes"));
    assert!(!saved.contains(profile.path().to_str().unwrap()));
    std::fs::write(&path, "Different contents at the old path").unwrap();

    for (environment, project, operate) in [
        ("other", "project", true),
        ("fixture", "other", true),
        ("fixture", "project", false),
    ] {
        let f = open_drafts(cx, profile.path(), environment, project, operate);
        assert!(f.w.debug_bounds("remote-draft-files").is_none());
        assert!(f.w.debug_bounds("attachment-document").is_none());
        close_drafts(f);
    }

    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    f.assert_visible("remote-draft-files");
    assert!(f.w.debug_bounds("remote-restore-files").is_none());
    f.w.simulate_input("Read the original");
    f.w.simulate_keystrokes("enter");
    f.w.run_until_parked();
    assert!(f.commands.is_empty());
    allow_draft_files(&mut f);
    f.assert_visible("remote-restore-files");
    let mut guest = super::fixture::config(false);
    guest.can_operate = false;
    f.event(Event::Config(guest));
    f.event(Event::Shell(super::fixture::listing("main")));
    assert!(f.w.debug_bounds("remote-draft-files").is_none());
    allow_draft_files(&mut f);
    assert!(f.w.debug_bounds("remote-restore-files").is_none());
    f.event(Event::Shell(super::fixture::listing("main")));
    f.click("remote-restore-files");
    f.assert_visible("attachment-document");
    assert!(f.commands.is_empty());
    f.click("remote-send");
    let Command::Send { text, images, .. } = f.commands.try_recv().unwrap() else {
        panic!("expected a reviewed draft")
    };
    assert_eq!(text, "Read the original");
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].name(), "notes.txt");
    assert_eq!(images[0].byte_count(), "Original notes".len());
    f.replace("New thought");
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });
    close_drafts(f);

    let f = open_drafts(cx, profile.path(), "fixture", "project", true);
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "New thought")
    });
    assert!(f.w.debug_bounds("remote-draft-files").is_none());
    close_drafts(f);
}

#[gpui::test]
fn connected_drafts_reopen_only_in_their_writable_environment_without_replay(
    cx: &mut TestAppContext,
) {
    use t3_client::{Command, Error, Event};
    cx.update(crate::initialize);
    let profile = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let mut f = open_drafts(cx, profile.path(), "first", "project", true);
    f.w.simulate_input("Review this change");
    f.click("remote-send");
    assert!(
        matches!(f.commands.try_recv(), Ok(Command::Send { text, .. }) if text == "Review this change")
    );
    f.event(Event::Error(Error::Uncertain));
    f.w.simulate_input(" again");
    close_drafts(f);

    for (root, environment, project, operate) in [
        (other.path(), "first", "project", true),
        (profile.path(), "other", "project", true),
        (profile.path(), "first", "another", true),
    ] {
        let f = open_drafts(cx, root, environment, project, operate);
        f.server
            .read_with(f.w, |s, cx| assert!(s.draft.read(cx).value().is_empty()));
        close_drafts(f);
    }

    let mut f = open_drafts(cx, profile.path(), "first", "project", false);
    f.server
        .read_with(f.w, |s, cx| assert!(s.draft.read(cx).value().is_empty()));
    let mut access = super::fixture::config(false);
    access.environment_id = "first".into();
    f.event(Event::Config(access));
    f.server
        .read_with(f.w, |s, cx| assert!(s.draft.read(cx).value().is_empty()));
    f.event(Event::Shell(super::fixture::listing("main")));
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(
            s.draft.read(cx).value().as_str(),
            "Review this change again"
        );
        assert!(s.images.is_empty() && s.pending.is_none());
    });
    f.click("remote-send");
    assert!(
        matches!(f.commands.try_recv(), Ok(Command::Send { text, .. }) if text == "Review this change again")
    );
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });
    close_drafts(f);
    let f = open_drafts(cx, profile.path(), "first", "project", true);
    f.server
        .read_with(f.w, |s, cx| assert!(s.draft.read(cx).value().is_empty()));
    close_drafts(f);
}

#[gpui::test]
fn connected_drafts_require_reselection_after_loss_and_remember_removal(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("notes.txt");
    std::fs::write(&path, "Authorization: Bearer private-fixture").unwrap();
    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    f.w.simulate_input("Keep the request");
    paste_draft_file(&mut f, &path);
    f.assert_visible("attachment-document");
    close_drafts(f);
    std::fs::remove_file(&path).unwrap();
    let file = saved_drafts(profile.path());
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(!saved.contains("private-fixture") && !saved.contains("notes.txt"));

    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    f.assert_visible("remote-draft-files");
    assert!(f.w.debug_bounds("remote-restore-files").is_none());
    paste_draft_file(&mut f, &path);
    f.server.read_with(f.w, |s, _| assert!(s.problem.is_some()));
    f.assert_visible("remote-draft-files");
    f.w.simulate_keystrokes("enter");
    f.click("remote-send");
    assert!(f.commands.is_empty());
    std::fs::write(&path, "Revised notes").unwrap();
    paste_draft_file(&mut f, &path);
    f.assert_visible("attachment-document");
    assert!(f.w.debug_bounds("remote-draft-files").is_none());
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("Revised notes")
    );
    f.click("remote-remove-image-0");
    close_drafts(f);

    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    assert!(f.w.debug_bounds("remote-draft-files").is_none());
    assert!(
        !std::fs::read_to_string(&file)
            .unwrap()
            .contains("Revised notes")
    );
    f.click("remote-send");
    assert!(
        matches!(f.commands.try_recv(), Ok(t3_client::Command::Send { text, images, .. })
        if text == "Keep the request" && images.is_empty())
    );
    close_drafts(f);
}

fn saved_drafts(profile: &std::path::Path) -> std::path::PathBuf {
    std::fs::read_dir(profile)
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("server-drafts-")
        })
        .unwrap()
        .path()
}

#[gpui::test]
fn connected_drafts_keep_text_and_block_sending_when_files_exceed_the_store_limit(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("notes.txt");
    std::fs::write(&path, "a".repeat(128 * 1024)).unwrap();
    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    f.w.simulate_input("Compare the files");
    f.w.write_to_clipboard(gpui::ClipboardItem {
        entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            std::iter::repeat_n(path, 33).collect(),
        ))],
    });
    f.w.simulate_keystrokes("secondary-v");
    f.w.run_until_parked();
    f.assert_visible("remote-images-ready");
    close_drafts(f);
    let file = saved_drafts(profile.path());
    assert!(file.metadata().unwrap().len() <= 4 << 20);
    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    f.assert_visible("remote-draft-files");
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Compare the files");
    });
    f.w.simulate_keystrokes("enter");
    f.w.run_until_parked();
    assert!(f.commands.is_empty());
    close_drafts(f);
}

#[gpui::test]
fn connected_drafts_leave_an_exposed_store_untouched(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    cx.update(crate::initialize);
    let profile = tempfile::tempdir().unwrap();
    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    let path = profile.path().join("notes.txt");
    std::fs::write(&path, "Local notes").unwrap();
    paste_draft_file(&mut f, &path);
    close_drafts(f);
    let file = saved_drafts(profile.path());
    let original = std::fs::read(&file).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();

    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    f.assert_visible("remote-drafts-unavailable");
    assert!(f.w.debug_bounds("remote-restore-files").is_none());
    f.w.simulate_input("Keep this edit in memory");
    close_drafts(f);
    assert_eq!(std::fs::read(&file).unwrap(), original);
}

#[gpui::test]
fn connected_drafts_omit_unscreened_files_and_discard_all_targets(cx: &mut TestAppContext) {
    use std::os::unix::fs::MetadataExt;

    cx.update(crate::initialize);
    let profile = tempfile::tempdir().unwrap();
    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    allow_draft_files(&mut f);
    let path = profile.path().join("budget.csv");
    std::fs::write(&path, b"Never copy these bytes").unwrap();
    paste_draft_file(&mut f, &path);
    f.assert_visible("attachment-document");
    f.w.simulate_input("For the existing thread");
    f.w.run_until_parked();
    f.w.executor().advance_clock(Duration::from_secs(1));
    f.w.run_until_parked();
    let file = saved_drafts(profile.path());
    let saved = std::fs::read_to_string(&file).unwrap();
    assert_eq!(file.metadata().unwrap().mode() & 0o077, 0);
    assert!(saved.contains("For the existing thread"));
    assert!(!saved.contains("budget.csv") && !saved.contains("Never copy these bytes"));

    f.click("new-connected-thread");
    f.click("remote-project-0");
    assert!(f.w.debug_bounds("remote-draft-files").is_none());
    let second = profile.path().join("plan.md");
    std::fs::write(&second, "Steps to review").unwrap();
    paste_draft_file(&mut f, &second);
    f.assert_visible("attachment-document");
    f.w.simulate_input("For the new thread");
    close_drafts(f);
    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "For the existing thread");
        assert!(s.images.is_empty());
    });
    f.assert_visible("remote-draft-files");
    assert!(f.w.debug_bounds("remote-restore-files").is_none());
    f.click("remote-drop-files");
    assert!(f.w.debug_bounds("remote-draft-files").is_none());
    f.replace("Authorization: Bearer private-fixture");
    allow_draft_files(&mut f);
    f.click("new-connected-thread");
    f.click("remote-project-0");
    f.assert_visible("remote-restore-files");
    f.click("remote-restore-files");
    f.assert_visible("attachment-document");
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "For the new thread");
    });
    close_drafts(f);
    assert!(
        !std::fs::read_to_string(&file)
            .unwrap()
            .contains("private-fixture")
    );
    let mut f = open_drafts(cx, profile.path(), "fixture", "project", true);
    f.server
        .read_with(f.w, |s, cx| assert!(s.draft.read(cx).value().is_empty()));
    f.w.simulate_input("One last edit");
    f.click("disconnect");
    f.click("discard-connection");
    close_drafts(f);
    assert!(!file.exists());
}

#[gpui::test]
fn connected_issues_browse_without_agent_access_and_drop_stale_pages(cx: &mut TestAppContext) {
    use super::fixture::{Fixture, config, listing};
    use globe_core::git::issues::{
        State,
        browse::{Comment, Items, Page, Request, Summary},
    };
    use t3_client::{Command, Event};

    let mut f = Fixture::new(cx, false);
    assert!(f.w.debug_bounds("remote-issues").is_none());
    let mut grant = config(false);
    grant.can_operate = false;
    grant.can_read_files = false;
    grant.can_use_terminal = false;
    grant.can_read_issues = true;
    f.event(Event::Config(grant.clone()));
    f.click("remote-issues");
    let next = |f: &Fixture<'_>| {
        let Command::Issues { request_id, query } = f.commands.try_recv().expect("issue request")
        else {
            panic!("expected a read-only issue request")
        };
        assert_eq!(query.project_id, "project");
        (request_id, query)
    };
    let (first, query) = next(&f);
    assert!(matches!(
        query.request,
        Request::List {
            state: Some(State::Open),
            ..
        }
    ));
    f.replace("draft");
    f.click("remote-issue-search");
    let (search, query) = next(&f);
    assert!(matches!(query.request, Request::List {query, ..} if query == "draft"));
    let row = || Summary {
        number: 7,
        title: "Lost draft".into(),
        state: State::Open,
        author: Some("reader".into()),
        comment_count: 1,
    };
    let reply = |request_id, items, more| Event::Issues {
        request_id,
        result: Ok(Arc::new(Page {
            project_id: "project".into(),
            page: 1,
            items,
            more,
        })),
    };
    f.event(reply(first, Items::List(vec![row()]), false));
    assert!(f.w.debug_bounds("remote-issue-0").is_none());
    f.event(reply(search, Items::List(vec![row()]), true));
    f.assert_visible("remote-issues-next");
    f.click("remote-issue-0");
    let (read, query) = next(&f);
    assert!(matches!(query.request, Request::Read { number: 7 }));
    f.event(reply(
        read,
        Items::Read {
            issue: row(),
            body: "Check the editor".into(),
            comments_unavailable: false,
            comments: vec![Comment {
                body: "Confirmed".into(),
                author: None,
                created_at: "2026-01-03".into(),
            }],
        },
        false,
    ));
    f.assert_visible("remote-issue-description");
    f.assert_visible("remote-issue-comment-0");
    f.click("remote-issues-back");
    f.click("remote-issues-next");
    let (second, query) = next(&f);
    assert_eq!(query.page, 2);
    assert!(matches!(query.request, Request::List {query, ..} if query == "draft"));
    f.event(Event::Config(config(false)));
    f.event(reply(second, Items::List(vec![row()]), false));
    assert!(f.w.debug_bounds("remote-issues").is_none());
    assert!(f.w.debug_bounds("remote-issue-0").is_none());
    f.server.read_with(f.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft")
    });
    f.event(Event::Config(grant));
    f.click("remote-issues");
    let _ = next(&f);
    let mut shell = listing("main");
    shell.projects.clear();
    f.event(Event::Shell(shell));
    assert!(f.w.debug_bounds("remote-issues-close").is_none());
    assert!(f.commands.is_empty());
}
