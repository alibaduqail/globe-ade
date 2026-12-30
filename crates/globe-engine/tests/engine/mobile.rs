//! A paired phone uses the same owner, queue and checkout as the desktop.

use super::{
    Accepted, Action, Answer, Client, Host, Model, Provider, RESULT, Rejection, State, TEXT,
    Thread, git, in_git, leave_out_the_notes_of_the_test, limited, replay, replied, request, send,
    settings, stopped, submit, until, verdict,
};
use globe_engine::engine::{Organize, changes::ErrorCode};
use std::{fs, time::Duration};

#[test]
fn a_server_refreshes_models_only_after_a_client_requests_them() {
    let host = Host::new(&replay(TEXT, &[]));
    assert!(!host.engine.models_read());
    let _ = host.engine.models();
    let _ = host.engine.models();
    assert!(host.engine.models_read());
    assert!(!host.engine.models_read());
}

#[test]
fn a_server_can_check_for_running_agents_without_a_prompt_slipping_through() {
    let host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    let space = host.space();
    host.engine
        .with_project_threads(&host.project(), |threads| {
            assert_eq!(threads.len(), 1);
            assert_eq!(threads[0].id(), thread.id());
            assert_eq!(
                verdict(send(&host, "existing", &thread, "Wait")),
                Err(Rejection::Busy)
            );
            assert_eq!(
                verdict(host.engine.start_thread("new", &space, "Wait", settings())),
                Err(Rejection::Busy)
            );
            assert_eq!(host.received(), 0);
            assert!(!thread.busy());
        });
    assert_eq!(
        verdict(send(&host, "later", &thread, "Send")),
        Ok(Accepted::Started)
    );
    replied(&thread, 1);
    assert_eq!(host.received(), 1);
}

#[test]
fn a_remote_resume_leaves_the_hosts_scheduled_queue_alone() {
    let host = Host::new(&limited());
    let thread = stopped(&host, Duration::from_secs(60));
    let at = thread.read(Thread::goes_on_ms);
    let status = Client::new(&thread).status;
    assert!(!status.paused);
    let entry = status.queue[0].name.clone();
    let resume = host
        .engine
        .organize("continue-early", thread.id(), Organize::ResumeQueue(entry));
    assert!(matches!(verdict(resume), Err(Rejection::Failed(_))));
    assert_eq!(thread.read(Thread::goes_on_ms), at);
    assert_eq!(thread.state(), State::Failed);
}

#[test]
fn a_phone_names_the_same_queued_message_after_restart_and_renumbering() {
    let mut host = Host::new(&replay(TEXT, &[RESULT]));
    let thread = host.thread();
    assert_eq!(
        verdict(send(&host, "a", &thread, "First")),
        Ok(Accepted::Started)
    );
    host.wait_for_lines(1);
    for (change, text) in [("b", "Discard me"), ("c", "Keep me")] {
        assert_eq!(
            verdict(send(&host, change, &thread, text)),
            Ok(Accepted::Queued)
        );
    }
    let id = thread.id().to_owned();
    let queue = Client::new(&thread).status.queue;
    assert_eq!(queue.len(), 2);
    let gone = &queue[0];
    let kept = &queue[1];
    assert_ne!(gone.name, kept.name);
    assert_ne!(kept.name, "c");
    assert_eq!(kept.change.as_deref(), Some("c"));
    assert_eq!(kept.message.text, "Keep me");
    let remove = Organize::RemoveQueued(gone.name.clone());
    for _ in 0..2 {
        assert_eq!(
            verdict(host.engine.organize("remove", &id, remove.clone())),
            Ok(Accepted::Done)
        );
    }
    thread.drain_saves();
    host.restart();
    let thread = host.engine.thread(&id).unwrap();
    thread.opened().recv_blocking().unwrap_err();
    let status = Client::new(&thread).status;
    assert!(status.paused);
    assert_eq!(status.queue, std::slice::from_ref(kept));
    for (key, what) in [
        ("old-remove", remove),
        ("old-resume", Organize::ResumeQueue(gone.name.clone())),
    ] {
        assert_eq!(
            verdict(host.engine.organize(key, &id, what)),
            Err(Rejection::NotFound)
        );
    }
    assert_eq!(host.received(), 1);
    host.release("release");
    let resume = Organize::ResumeQueue(kept.name.clone());
    for _ in 0..2 {
        assert_eq!(
            verdict(host.engine.organize("go", &id, resume.clone())),
            Ok(Accepted::Done)
        );
    }
    replied(&thread, 2);
    assert!(thread.queue().is_empty());
    assert_eq!(
        thread.record().session.turns()[1].prompt.as_deref(),
        Some("Keep me")
    );
    assert_eq!(host.received(), 2);
}

#[test]
fn organization_retries_never_toggle_or_overwrite_a_later_edit() {
    let host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    submit(&thread, "Explain the change");
    replied(&thread, 1);
    let change = |key, what| verdict(host.engine.organize(key, thread.id(), what));
    for key in ["first", "again"] {
        assert_eq!(change(key, Organize::Pin(true)), Ok(Accepted::Done));
        assert!(thread.record().pinned);
    }
    let rename = Organize::Rename("  Phone title  ".into());
    assert_eq!(change("title", rename.clone()), Ok(Accepted::Done));
    assert_eq!(thread.record().title, "Phone title");
    thread.desk(Action::Rename("Edited later".into())).unwrap();
    assert_eq!(change("title", rename), Ok(Accepted::Done));
    assert_eq!(thread.record().title, "Edited later");
    for key in ["settle", "settle-again"] {
        assert_eq!(change(key, Organize::Settle(true)), Ok(Accepted::Done));
        assert!(thread.read(Thread::settled));
    }
    assert_eq!(
        change("reopen", Organize::Settle(false)),
        Ok(Accepted::Done)
    );
    assert!(!thread.read(Thread::settled));
}

#[test]
fn only_the_lost_session_shown_on_the_phone_can_be_forgotten() {
    let host = Host::new(&replay(TEXT, &[]));
    let thread = host.thread();
    submit(&thread, "First");
    until(&thread, |t| !t.busy() && t.agent().is_none());
    let fresh = |key, turn| {
        verdict(
            host.engine
                .organize(key, thread.id(), Organize::StartFresh(turn)),
        )
    };
    assert!(matches!(fresh("healthy", 0), Err(Rejection::Failed(_))));
    assert!(thread.record().resume(&Model::default()).is_some());
    let gone = include_str!("../../../../fixtures/claude-code/resume-missing.jsonl");
    let cli = host.dir.path().join("gone");
    globe_testing::script(&cli, &(replay(gone, &[]) + "exit 1\n"));
    thread.use_program(cli);
    submit(&thread, "Again");
    until(&thread, |t| !t.busy() && t.agent().is_none());
    let turn = Client::new(&thread).status.lost.unwrap();
    assert!(matches!(
        fresh("stale", turn + 1),
        Err(Rejection::Failed(_))
    ));
    assert!(thread.read(Thread::session_lost));
    assert_eq!(fresh("fresh", turn), Ok(Accepted::Done));
    assert_eq!(fresh("fresh", turn), Ok(Accepted::Done));
    assert_eq!(Client::new(&thread).status.lost, None);
    assert_eq!(thread.record().resume(&Model::default()), None);
}

#[test]
fn a_queued_provider_switch_does_not_broaden_a_phone_answer() {
    let ask = include_str!("../../../../fixtures/claude-code/ask-question.jsonl");
    let host = Host::new(&replay(ask, &[]));
    let thread = host.thread();
    let mut client = Client::new(&thread);
    submit(&thread, "Choose");
    let id = request(&mut client);
    thread
        .desk(Action::SetModel(Model {
            provider: Provider::Codex,
            ..Model::default()
        }))
        .unwrap();
    let status = Client::new(&thread).status;
    assert_eq!(status.model.provider, Provider::Codex);
    assert_eq!(status.active_provider, Provider::Claude);
    let reply = |key, answer| verdict(host.engine.answer(key, thread.id(), &id, answer));
    let choices = vec![vec!["Something else".into()]];
    assert!(matches!(
        reply("phone", Answer::Choices(choices.clone())),
        Err(Rejection::Invalid(_))
    ));
    assert_eq!(
        reply(
            "form",
            Answer::Question {
                choices,
                files: None
            }
        ),
        Ok(Accepted::Done)
    );
    replied(&thread, 1);
    assert!(
        fs::read_to_string(host.project().join("received"))
            .unwrap()
            .contains("Something else")
    );
}

#[test]
fn knowing_a_side_chat_id_does_not_give_a_phone_its_parents_checkout() {
    let host = in_git("echo 'Parent work' > notes");
    let parent = host.thread();
    submit(&parent, "Write a note");
    replied(&parent, 1);
    parent
        .desk(Action::SetHistory {
            index: 0,
            enabled: true,
        })
        .unwrap();
    let side = parent.start_side_chat("Private question".into()).unwrap();
    assert_eq!(
        side.read(Thread::working_directory),
        parent.read(Thread::working_directory)
    );
    assert!(parent.list_changes().recv_blocking().unwrap().is_ok());
    assert_eq!(
        side.list_changes()
            .recv_blocking()
            .unwrap()
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let title = side.record().title;
    let rename = host
        .engine
        .organize("rename", side.id(), Organize::Rename("Other".into()));
    assert_eq!(verdict(rename), Err(Rejection::NotFound));
    assert_eq!(side.record().title, title);
    assert_eq!(
        verdict(send(&host, "send", &side, "Other")),
        Err(Rejection::NotFound)
    );
    assert_eq!(side.record().draft, "Private question");
}

#[test]
fn a_phone_reads_only_current_changes_in_the_threads_own_worktree() {
    let host = in_git("echo 'New text' > notes");
    leave_out_the_notes_of_the_test(&host);
    let thread = host.thread();
    let list = || thread.list_changes().recv_blocking().unwrap();
    assert_eq!(list().unwrap_err().code, ErrorCode::Failed);
    submit(&thread, "Write a note");
    replied(&thread, 1);
    let files = list().unwrap();
    assert_eq!(files.total, 1);
    let note = &files.files[0];
    assert_eq!(note.path, "notes");
    let read = || thread.read_change(note.id.clone()).recv_blocking().unwrap();
    let diff = read().unwrap();
    assert!(!diff.binary && !diff.cut);
    assert!(diff.diff.contains("+New text"));
    fs::remove_file(thread.read(Thread::working_directory).join("notes")).unwrap();
    fs::write(host.project().join("notes"), "Other text").unwrap();
    assert_eq!(read().unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(list().unwrap().total, 0);
    // A guarded Git read refuses oversized rules. Its error includes the
    // private file's absolute path, which must stay on this computer.
    let rules = host.dir.path().join("private-attributes");
    fs::write(&rules, vec![b'x'; (1 << 20) + 1]).unwrap();
    git(
        &host.project(),
        &["config", "core.attributesFile", rules.to_str().unwrap()],
    );
    let error = list().unwrap_err();
    assert_eq!(error.code, ErrorCode::Failed);
    assert!(!error.message.contains("private-attributes"));
    assert!(!error.message.contains(host.dir.path().to_str().unwrap()));
    thread.close();
    assert_eq!(list().unwrap_err().code, ErrorCode::NotFound);
}
