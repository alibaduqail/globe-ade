use super::{
    History, Record, Worker, begun, click, composer::program, finish, open, pick, wait, wait_for,
};
use crate::chat::{Action, Chat, Tool};
use globe_core::{
    git::{
        self, Target,
        github::{Checks, PullRequest, Stage},
    },
    process::{Leftovers, Limit, capture},
    runtime::{Permissions, repositories::actions::HandoffSetup},
    session::Outcome,
};
use globe_engine::{
    engine::ThreadHandle,
    thread::{State, Thread, WorkspaceChoice},
};
use gpui::{AppContext, Modifiers, MouseButton, TestAppContext, px, size};
use gpui_component::Root;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

pub(crate) fn git(path: &Path, args: &[&str]) -> String {
    let mut command = Command::new("/usr/bin/git");
    command
        .current_dir(path)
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
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let timeout = Duration::from_secs(30);
    let limit = Limit::Complete(1 << 20);
    let out =
        capture(&mut command, timeout, limit, Leftovers::Stop, |_| false).expect("run fixture Git");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("fixture output")
        .trim()
        .to_owned()
}

pub(crate) fn project(temp: &Path) -> PathBuf {
    let root = temp.join("sample project");
    fs::create_dir(&root).expect("project");
    let root = root.canonicalize().expect("project path");
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("module"), "base").expect("seed");
    git(&root, &["add", "module"]);
    git(&root, &["commit", "-m", "Base"]);
    git(&root, &["branch", "alternative"]);
    fs::write(root.join("module"), "user changes").expect("edit");
    root
}

pub(crate) fn idle(thread: &ThreadHandle) -> bool {
    thread.read(|t| !t.busy() && t.agent().is_none() && t.state() != State::Saving)
}

pub(crate) fn agent(temp: &Path) -> PathBuf {
    replay_agent(
        temp,
        include_str!("../../../../../fixtures/claude-code/text.jsonl"),
    )
}

fn replay_agent(temp: &Path, exchange: &str) -> PathBuf {
    let program = temp.join("replay");
    let mut script =
        String::from("#!/bin/sh\nset -eu\nIFS= read -r line\nprintf '%s\\n' \"$line\" >> module\n");
    for line in exchange.lines() {
        let step: serde_json::Value = serde_json::from_str(line).expect("recorded exchange");
        if step["dir"] == "out" {
            let msg = step["msg"].to_string().replace('\'', "'\\''");
            script.push_str(&format!("printf '%s\\n' '{msg}'\n"));
        }
    }
    globe_testing::script(&program, &script);
    program
}

#[gpui::test]
fn separate_prompts_use_separate_checkouts_and_resume_in_place(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let mock = agent(temp.path());
    let storage = temp.path().join("support");
    let mut worker = Worker::start(storage.clone());
    let mut paths = vec![];
    for text in ["first edit", "second edit"] {
        let (chat, w) = open(cx, Record::new(root.clone()), &worker);
        chat.update(w, |chat, _| chat.thread.use_program(mock.clone()));
        w.simulate_input(text);
        click(w, "send");
        wait(&chat, w, |chat| idle(&chat.thread));
        let path = chat.read_with(w, |chat, _| {
            assert_eq!(
                chat.thread.state().label(),
                "Done",
                "{:?}",
                chat.thread.error()
            );
            assert!(branch(chat).unwrap().starts_with("globe/"));
            chat.working_directory()
        });
        assert_ne!(path, root);
        let module = fs::read_to_string(path.join("module")).unwrap();
        assert!(module.starts_with("base") && module.contains(text));
        paths.push(path);
    }
    assert_ne!(paths[0], paths[1]);
    assert!(
        !fs::read_to_string(paths[0].join("module"))
            .unwrap()
            .contains("second edit")
    );
    worker.finish();
    let mut records = History::new(storage.clone()).load(&root).unwrap();
    assert_eq!(records.len(), 2);
    let saved = records.swap_remove(
        records
            .iter()
            .position(|r| r.title == "first edit")
            .unwrap(),
    );
    let worker = Worker::start(storage);
    let (chat, w) = open(cx, saved, &worker);
    chat.update(w, |chat, _| chat.thread.use_program(mock));
    w.simulate_input("resumed edit");
    click(w, "send");
    wait(&chat, w, |c| !c.thread.busy() && c.thread.agent().is_none());
    assert!(
        fs::read_to_string(paths[0].join("module"))
            .unwrap()
            .contains("resumed edit")
    );
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );

    fs::rename(&paths[0], temp.path().join("moved")).unwrap();
    w.simulate_input("must not reach project");
    click(w, "send");
    wait(&chat, w, |c| !c.thread.busy());
    chat.read_with(w, |chat, cx| {
        assert!(chat.thread.error().is_some());
        assert_eq!(
            chat.draft_field().unwrap().read(cx).value(),
            "must not reach project"
        );
        assert_eq!(chat.turns().len(), 2);
    });
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
}

#[gpui::test]
fn local_workspace_keeps_a_dirty_project_and_its_branch_through_reload(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    git(&root, &["switch", "alternative"]);
    let storage = temp.path().join("support");
    let mut worker = Worker::start(storage.clone());
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.simulate_input("edit locally");
    click(w, "workspace-local");
    w.run_until_parked();
    assert!(w.debug_bounds("git-setup").is_none());
    assert!(w.debug_bounds("left-behind").is_none());
    chat.read_with(w, |chat, cx| {
        assert!(chat.can_toggle_workspace(cx));
        assert_eq!(chat.checkout_branch().as_deref(), Some("alternative"));
        assert_eq!(chat.draft_value(cx), "edit locally");
    });
    chat.update(w, |chat, _| chat.shutdown());
    finish(&mut worker, &chat, w);

    let record = History::new(storage.clone()).load(&root).unwrap().remove(0);
    let worker = Worker::start(storage);
    let (chat, w) = open(cx, record, &worker);
    chat.update(w, |chat, _| chat.thread.use_program(agent(temp.path())));
    chat.read_with(w, |chat, cx| {
        assert_eq!(
            chat.thread.read(Thread::workspace_choice),
            WorkspaceChoice::Project
        );
        assert_eq!(chat.draft_value(cx), "edit locally");
    });
    // The agent hasn't received the prompt yet while the paste is saved.
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            assert!(chat.paste(&super::pictures::copied(), window, cx));
            chat.submit(window, cx);
            chat.toggle_workspace(window, cx);
            assert!(!chat.can_toggle_workspace(cx));
        })
    });
    w.run_until_parked();
    wait(&chat, w, |c| !c.thread.busy() && c.thread.agent().is_none());
    chat.read_with(w, |chat, cx| {
        assert_eq!(
            chat.thread.state().label(),
            "Done",
            "{:?}",
            chat.thread.error()
        );
        assert!(!chat.can_toggle_workspace(cx));
        assert_eq!(chat.working_directory(), root);
        assert_eq!(chat.turns()[0].pictures.len(), 1);
    });
    assert!(w.debug_bounds("workspace-worktree").is_none());
    let contents = fs::read_to_string(root.join("module")).unwrap();
    assert!(contents.starts_with("user changes") && contents.contains("edit locally"));
    assert_eq!(git(&root, &["branch", "--show-current"]), "alternative");
    assert_eq!(
        git(&root, &["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        1
    );
}

#[gpui::test]
fn a_send_pressed_for_a_worktree_never_reaches_the_local_checkout(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    chat.update(w, |c, _| c.thread.use_program(agent(temp.path())));
    w.simulate_input("use an isolated folder");
    let send = w.debug_bounds("send").unwrap().center();
    w.simulate_mouse_down(send, MouseButton::Left, Modifiers::default());
    w.update(|window, cx| chat.update(cx, |c, cx| c.toggle_workspace(window, cx)));
    w.run_until_parked();
    assert!(w.debug_bounds("send").unwrap().contains(&send));
    w.simulate_mouse_up(send, MouseButton::Left, Modifiers::default());
    chat.read_with(w, |chat, cx| {
        assert_eq!(
            chat.thread.read(Thread::workspace_choice),
            WorkspaceChoice::Project
        );
        assert_eq!(chat.draft_value(cx), "use an isolated folder");
        assert!(!chat.thread.busy() && chat.turns().is_empty());
    });
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
}

#[gpui::test]
fn switching_a_draft_waits_for_the_local_terminal_and_opens_the_next_one_in_its_worktree(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.toggle_workspace(window, cx)));
    w.run_until_parked();
    w.simulate_input("leave this here");
    click(w, "terminal");
    wait(&chat, w, |c| !c.thread.busy());
    chat.read_with(w, |chat, cx| assert!(!chat.can_toggle_workspace(cx)));
    run_and_exit(w, "printf local > terminal-note");
    assert_eq!(
        fs::read_to_string(root.join("terminal-note")).unwrap(),
        "local"
    );
    end_terminal(w);
    click(w, "workspace-worktree");
    w.run_until_parked();
    assert!(w.debug_bounds("git-setup").is_some());
    click(w, "terminal");
    wait(&chat, w, |c| !c.thread.busy());
    let cwd = chat.read_with(w, |chat, cx| {
        assert!(!chat.can_toggle_workspace(cx));
        assert_eq!(chat.draft_value(cx), "leave this here");
        chat.working_directory()
    });
    assert_ne!(cwd, root);
    run_and_exit(w, "printf isolated > terminal-note");
    assert_eq!(
        fs::read_to_string(cwd.join("terminal-note")).unwrap(),
        "isolated"
    );
    assert_eq!(
        fs::read_to_string(root.join("terminal-note")).unwrap(),
        "local"
    );
    end_terminal(w);
}

#[gpui::test]
fn setup_selects_a_base_and_review_round_trips_to_the_draft(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.simulate_resize(size(px(440.), px(484.)));
    w.run_until_parked();
    w.simulate_input("unfinished draft");
    click(w, "git-setup");
    w.run_until_parked();
    click(w, "git-base-1");
    click(w, "git-branch-name");
    w.simulate_keystrokes("secondary-a");
    let create = w.debug_bounds("git-create").unwrap().center();
    w.simulate_mouse_down(create, MouseButton::Left, Modifiers::default());
    w.simulate_input("feature/small");
    w.run_until_parked();
    w.simulate_mouse_up(create, MouseButton::Left, Modifiers::default());
    chat.read_with(w, |chat, _| {
        assert!(!chat.thread.busy() && chat.thread.record().worktree().is_none());
    });
    click(w, "git-create");
    wait(&chat, w, |chat| !chat.thread.busy());
    chat.read_with(w, |chat, _| {
        assert_eq!(
            branch(chat).as_deref(),
            Some("feature/small"),
            "{:?}",
            chat.thread.error()
        );
        assert_eq!(
            chat.thread.record().worktree().unwrap().base.as_deref(),
            Some("alternative")
        );
    });
    click(w, "git-changes");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("git-empty").is_some());
    click(w, "git-back");
    chat.read_with(w, |chat, cx| {
        assert_eq!(
            chat.draft_field().unwrap().read(cx).value(),
            "unfinished draft"
        )
    });
    assert!(w.debug_bounds("send").is_some());
    assert!(w.debug_bounds("workspace-local").is_none());
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
}

#[gpui::test]
fn the_chat_summary_reviews_only_the_files_in_the_last_turn(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    chat.update(w, |chat, _| chat.thread.use_program(agent(temp.path())));
    w.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(800.)));
    assert!(w.debug_bounds("last-turn-1").is_none());
    w.simulate_input("Edit the module");
    click(w, "send");
    wait_for(w, "turn 1 summary", |w| {
        w.debug_bounds("last-turn-1").is_some()
    });
    let folder = chat.read_with(w, |chat, _| chat.working_directory());
    fs::write(folder.join("later"), "made after the reply").unwrap();
    w.simulate_input("Keep this draft");
    click(w, "last-turn-1");
    wait_for(w, "stored turn", |w| {
        w.debug_bounds("git-selected-turn-1").is_some() && w.debug_bounds("git-file-0").is_some()
    });
    assert!(w.debug_bounds("git-file-1").is_none());
    assert!(w.debug_bounds("git-stage").is_none());
    click(w, "git-back");
    w.run_until_parked();
    assert_eq!(
        chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
        Some("Keep this draft")
    );
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
}

#[gpui::test]
fn changes_reopens_the_selected_turn_after_another_reply(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    chat.update(w, |chat, _| chat.thread.use_program(agent(temp.path())));
    let say = |w: &mut gpui::VisualTestContext, prompt: &str, count| {
        w.simulate_input(prompt);
        click(w, "send");
        wait(&chat, w, |chat| {
            chat.thread.read(|t| {
                t.record().session.turns().len() == count && !t.busy() && t.kept_last_reply()
            }) && chat.thread.agent().is_none()
        });
    };
    say(w, "first edit", 1);
    let folder = chat.read_with(w, |chat, _| chat.working_directory());
    fs::write(folder.join("later"), "between turns\n").unwrap();
    click(w, "git-changes");
    wait_for(w, "current changes", |w| {
        w.debug_bounds("git-file-1").is_some()
    });
    assert!(w.debug_bounds("git-since").is_none());
    click(w, "git-turns");
    w.run_until_parked();
    click(w, "git-turn-1");
    w.run_until_parked();
    assert!(w.debug_bounds("git-selected-turn-1").is_some());
    assert!(w.debug_bounds("git-file-0").is_some());
    assert!(w.debug_bounds("git-file-1").is_none());
    assert!(w.debug_bounds("git-add").is_none());
    click(w, "git-back");
    w.run_until_parked();
    say(w, "second edit", 2);
    click(w, "git-changes");
    wait_for(w, "saved turn", |w| {
        w.debug_bounds("git-selected-turn-1").is_some()
    });
    assert!(w.debug_bounds("git-since").is_some());
    w.simulate_keystrokes("t up enter");
    w.run_until_parked();
    assert!(w.debug_bounds("git-selected-turn-2").is_some());
    click(w, "git-everything");
    w.run_until_parked();
    assert!(w.debug_bounds("git-file-1").is_some());
    assert!(w.debug_bounds("git-stage").is_some());
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
}

#[gpui::test]
fn changes_can_be_left_and_keeps_the_message_and_the_place(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    click(w, "git-setup");
    w.run_until_parked();
    click(w, "git-create");
    wait(&chat, w, |chat| !chat.thread.busy());
    let folder = chat.read_with(w, |chat, _| chat.working_directory());
    for name in ["a", "b", "c"] {
        fs::write(folder.join(name), "new\n").unwrap();
    }
    let show = |w: &mut gpui::VisualTestContext| {
        w.update(|window, cx| chat.update(cx, |chat, cx| chat.open_review(window, cx)));
        wait_for(w, "Changes", |w| w.debug_bounds("git-review").is_some());
    };
    let place = |w: &mut gpui::VisualTestContext| {
        chat.read_with(w, |chat, cx| {
            let review = chat.tools.review.as_ref().unwrap();
            review.read(cx).place(cx)
        })
    };
    let kept = ("Not staged b".to_owned(), "Three files".to_owned());
    show(w);
    w.simulate_keystrokes("down c");
    w.simulate_input("Three files");
    w.run_until_parked();
    assert_eq!(place(w), kept);

    // Escape, a tool and the command bar all lead out of it.
    let escape = |w: &mut gpui::VisualTestContext| {
        assert!(w.update(|window, cx| chat.update(cx, |chat, cx| chat.escape_tool(window, cx))));
        w.run_until_parked();
    };
    escape(w);
    assert!(w.debug_bounds("composer").is_some());
    show(w);
    assert_eq!(place(w), kept);
    chat.read_with(w, |chat, cx| {
        assert!(chat.can_open_tool(cx) && chat.tool_open(cx))
    });
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| chat.open_tool(Tool::Files, window, cx));
    });
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("explorer-row-0").is_some());
    show(w);
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.leave_tool(window, cx)));
    w.run_until_parked();
    // Files was open below.
    assert!(w.debug_bounds("explorer-row-0").is_some());
    show(w);
    assert_eq!(place(w), kept);
    escape(w);
    escape(w);
    assert!(w.debug_bounds("composer").is_some());

    // What is said about a line goes into the message, below the words that are there.
    w.simulate_input("Two things.");
    show(w);
    wait_for(w, "the text", |w| w.debug_bounds("git-line-0").is_some());
    let line = w.debug_bounds("git-line-0").unwrap().center();
    w.simulate_mouse_move(line, None, Default::default());
    w.run_until_parked();
    click(w, "git-comment-on-0");
    w.run_until_parked();
    w.simulate_input("Why?");
    w.simulate_keystrokes("secondary-enter");
    w.run_until_parked();
    w.simulate_input("Thanks");
    chat.read_with(w, |chat, cx| {
        let message = "Two things.\n\nb:1\n> new\nWhy?\n\nThanks";
        assert_eq!(chat.draft_value(cx), message);
    });

    // One that wasn't added yet, and still is open, is in the draft of the next Globe.
    show(w);
    wait_for(w, "the text", |w| w.debug_bounds("git-line-0").is_some());
    w.simulate_mouse_move(line, None, Default::default());
    w.run_until_parked();
    click(w, "git-comment-on-0");
    w.simulate_input("Later");
    w.run_until_parked();
    let draft = chat.update(w, |chat, _| {
        chat.shutdown();
        chat.thread.record().draft
    });
    assert_eq!(
        draft,
        "Two things.\n\nb:1\n> new\nWhy?\n\nThanks\n\nb:1\n> new\nLater"
    );
}

#[gpui::test]
fn a_workspace_switch_preserves_review_drafts_and_leaves_the_local_index_alone(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    click(w, "workspace-local");
    w.run_until_parked();
    click(w, "git-changes");
    wait_for(w, "Local changes", |w| {
        w.debug_bounds("git-stage").is_some()
    });
    click(w, "git-stage");
    wait_for(w, "Local staging", |w| {
        w.debug_bounds("git-unstage").is_some()
    });
    assert_eq!(git(&root, &["show", ":module"]), "user changes");
    click(w, "git-commit-message");
    w.simulate_input("Keep this message");
    click(w, "git-back");
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.toggle_workspace(window, cx)));
    chat.read_with(w, |chat, cx| assert!(!chat.can_toggle_workspace(cx)));
    click(w, "git-changes");
    wait_for(w, "Staged changes", |w| {
        w.debug_bounds("git-line-0").is_some()
    });
    chat.read_with(w, |chat, cx| {
        let review = chat.tools.review.as_ref().unwrap();
        assert_eq!(review.read(cx).place(cx).1, "Keep this message");
    });
    click(w, "git-commit-message");
    w.simulate_keystrokes("secondary-a backspace");
    let line = w.debug_bounds("git-line-0").unwrap().center();
    w.simulate_mouse_move(line, None, Modifiers::default());
    w.run_until_parked();
    click(w, "git-comment-on-0");
    w.simulate_input("Check this change");
    click(w, "git-comment-done");
    click(w, "git-back");
    click(w, "workspace-worktree");
    chat.read_with(w, |chat, cx| assert!(!chat.can_toggle_workspace(cx)));
    click(w, "git-changes");
    wait_for(w, "Review comments", |w| {
        w.debug_bounds("git-comments-add").is_some()
    });
    click(w, "git-comments-add");
    chat.read_with(w, |chat, cx| {
        assert!(chat.draft_value(cx).contains("Check this change"));
        assert!(chat.can_toggle_workspace(cx));
    });
    click(w, "workspace-worktree");
    w.run_until_parked();
    click(w, "git-setup");
    w.run_until_parked();
    click(w, "git-create");
    wait(&chat, w, |chat| !chat.thread.busy());
    let checkout = chat.read_with(w, |chat, _| chat.working_directory());
    assert_ne!(checkout, root);
    assert_eq!(git(&checkout, &["show", ":module"]), "base");
    assert_eq!(git(&root, &["show", ":module"]), "user changes");
}

#[gpui::test]
fn a_thread_in_the_project_folder_shows_what_changed_there(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (_, w) = open(cx, Record::new(root.clone()), &worker);
    assert!(w.debug_bounds("git-changes").is_none(), "nothing was sent");
    let mut record = Record::new(root);
    record
        .session
        .import_exchange("Previous question".into(), "Previous answer".into());
    let (chat, w) = open(cx, record, &worker);
    click(w, "git-changes");
    wait_for(w, "Changes", |w| w.debug_bounds("git-file-0").is_some());
    let place = chat.read_with(w, |chat, cx| {
        chat.tools.review.as_ref().unwrap().read(cx).place(cx).0
    });
    assert_eq!(place, "Not staged module");
    assert!(w.debug_bounds("git-merge").is_none());
}

#[gpui::test]
fn invalid_branch_keeps_setup_open_and_the_original_draft_intact(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.simulate_input("keep this draft");
    click(w, "git-setup");
    w.run_until_parked();
    w.simulate_input("invalid branch");
    w.simulate_keystrokes("enter");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("git-setup-error").is_some());
    assert_eq!(
        git(&root, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|s| s.starts_with("worktree "))
            .count(),
        1
    );
    click(w, "git-cancel-setup");
    chat.read_with(w, |chat, cx| {
        assert_eq!(
            chat.draft_field().unwrap().read(cx).value(),
            "keep this draft"
        );
        assert_eq!(chat.working_directory(), root);
    });
}

#[gpui::test]
fn cancelling_a_prompt_during_its_checkout_never_starts_the_agent(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let storage = temp.path().join("support");
    let mut worker = Worker::start(storage.clone());
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.simulate_input("do not send");
    let steps = chat.read_with(w, |c, _| c.thread.engine().hold_steps());
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.submit_to(agent(temp.path()), window, cx);
            chat.stop(cx);
        });
    });
    assert!(w.debug_bounds("preparing").is_some());
    steps.close();
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("preparing").is_none());
    chat.read_with(w, |chat, cx| {
        assert!(chat.thread.agent().is_none());
        assert_eq!(chat.thread.error(), None);
        assert_eq!(chat.draft_field().unwrap().read(cx).value(), "do not send");
    });
    pick(w, "settle");
    finish(&mut worker, &chat, w);
    let record = History::new(storage).load(&root).unwrap().remove(0);
    assert!(record.settled);
    assert!(record.session.turns().is_empty());
}

/// A Codex that answers one prompt in `cwd` and keeps what it was sent in `codex-input`.
pub(crate) fn codex(dir: &Path, cwd: &Path, model: &str) -> PathBuf {
    let program = dir.join("mock codex");
    let result = serde_json::json!({"model":model,"modelProvider":"openai","thread":{"id":"thread"},"cwd":cwd,
        "sandbox":{"type":"readOnly"},"approvalPolicy":"untrusted","approvalsReviewer":"user"});
    let script = r#"#!/bin/sh
set -eu
[ "$1" = "app-server" ]
recv() { IFS= read -r line; printf '%s\n' "$line" >> codex-input; }
recv
echo '{"id":0,"result":{}}'
recv
recv
echo '{"id":1,"result":CONFIG}'
recv
echo '{"id":2,"result":{"turn":{"id":"t","status":"inProgress"}}}'
echo '{"method":"item/started","params":{"threadId":"thread","turnId":"t","item":{"type":"agentMessage","id":"a","text":""}}}'
echo '{"method":"item/completed","params":{"threadId":"thread","turnId":"t","item":{"type":"agentMessage","id":"a","text":"Codex reply"}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
"#;
    globe_testing::script(&program, &script.replace("CONFIG", &result.to_string()));
    program
}

fn use_model(w: &mut gpui::VisualTestContext, selector: &'static str) {
    click(w, "choose-model");
    assert!(w.debug_bounds("model-picker").is_some());
    click(w, selector);
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("model-picker").is_none());
}

#[gpui::test]
fn provider_change_keeps_the_worktree_but_separates_histories(cx: &mut TestAppContext) {
    use crate::accounts::Provider;
    use serde_json::Value;
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let storage = temp.path().join("support");
    let mut worker = Worker::start(storage.clone());
    let claude = agent(temp.path());
    let replay = fs::read_to_string(&claude).unwrap();
    globe_testing::script(
        &claude,
        &replay.replace("set -eu", "set -eu\nprintf '%s\\n' \"$@\" > args"),
    );
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    chat.update(w, |chat, _| chat.thread.use_program(claude.clone()));
    w.simulate_input("first provider private context");
    use_model(w, "model-sonnet");
    click(w, "send");
    wait(&chat, w, |chat| {
        !chat.thread.busy() && chat.thread.agent().is_none()
    });
    let cwd = chat.read_with(w, |chat, _| chat.working_directory());
    let args = fs::read_to_string(cwd.join("args")).unwrap();
    assert!(args.contains("--model\nsonnet\n"));
    assert!(!args.contains("--resume"));
    assert!(w.debug_bounds("live-answer").is_some());
    assert!(!chat.read_with(w, |chat, _| chat.thread.read(Thread::shares_history)));
    click(w, "handoff-toggle");
    assert!(chat.read_with(w, |chat, _| chat.thread.read(Thread::shares_history)));
    use_model(w, "model-opus");
    w.simulate_input("second request");
    click(w, "send");
    wait(&chat, w, |chat| {
        !chat.thread.busy() && chat.thread.agent().is_none()
    });
    let args = fs::read_to_string(cwd.join("args")).unwrap();
    assert!(args.contains("--model\nopus\n") && args.contains("--resume\n"));
    let program = codex(temp.path(), &cwd, "local-model");
    chat.update(w, |chat, _| chat.thread.use_program(program));
    w.simulate_input("use this draft");
    click(w, "choose-model");
    w.simulate_input("local-model");
    click(w, "model-typed-codex");
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("handoff").is_some());
    click(w, "handoff-toggle");
    chat.read_with(w, |chat, _| {
        assert!(!chat.thread.read(|thread| thread.shares_history()))
    });
    chat.read_with(w, |chat, cx| {
        assert_eq!(
            chat.draft_field().unwrap().read(cx).value(),
            "use this draft"
        )
    });
    click(w, "send");
    wait(&chat, w, |chat| idle(&chat.thread));
    chat.read_with(w, |chat, _| {
        assert_eq!(
            chat.thread.state().label(),
            "Done",
            "{:?}",
            chat.thread.error()
        );
        assert_eq!(chat.working_directory(), cwd);
        assert_eq!(chat.turns().len(), 3);
        assert_eq!(
            chat.thread.record().sources[&0].model.provider,
            Provider::Claude
        );
        assert_eq!(
            chat.thread.record().sources[&2].model.provider,
            Provider::Codex
        );
    });
    let transmitted = fs::read_to_string(cwd.join("codex-input")).unwrap();
    let wire: Vec<Value> = transmitted
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(wire[2]["method"], "thread/start");
    assert_eq!(wire[3]["params"]["model"], "local-model");
    assert_eq!(wire[3]["params"]["input"][0]["text"], "use this draft");
    assert!(!transmitted.contains("private context"));
    assert!(w.debug_bounds("handoff").is_none());
    finish(&mut worker, &chat, w);
    let saved = History::new(storage.clone()).load(&root).unwrap().remove(0);
    assert_eq!(saved.model.as_ref().unwrap().provider, Provider::Codex);
    let worker = Worker::start(storage);
    let (chat, w) = open(cx, saved, &worker);
    chat.update(w, |chat, _| chat.thread.use_program(claude));
    w.simulate_input("next request");
    use_model(w, "model-fable");
    chat.read_with(w, |chat, _| {
        assert!(!chat.thread.read(|thread| thread.shares_history()))
    });
    click(w, "handoff-toggle");
    click(w, "handoff");
    w.simulate_input(" with edits");
    click(w, "handoff");
    chat.read_with(w, |chat, cx| {
        let draft = chat.draft_field().unwrap().read(cx).value();
        assert_eq!(draft.matches("first provider private context").count(), 1);
        assert!(draft.contains("second request"));
        assert_eq!(draft.matches("Codex reply").count(), 1);
        assert!(draft.ends_with("next request with edits"));
        assert_eq!(draft.as_ref(), chat.thread.record().draft);
        assert!(!chat.thread.busy());
        assert_eq!(chat.turns().len(), 3);
    });
    click(w, "send");
    wait(&chat, w, |chat| {
        !chat.thread.busy() && chat.thread.agent().is_none()
    });
    let args = fs::read_to_string(cwd.join("args")).unwrap();
    assert!(!args.contains("--resume"), "{args}");
    assert!(args.contains("--model\nfable\n"));
    assert!(
        fs::read_to_string(cwd.join("module"))
            .unwrap()
            .contains("Codex reply")
    );
    click(w, "handoff-toggle");
    assert!(!chat.read_with(w, |chat, _| chat.thread.read(Thread::shares_history)));
    use_model(w, "model-gpt-6.3-astra");
    w.simulate_input("another question");
    click(w, "handoff");
    chat.read_with(w, |chat, cx| {
        let draft = chat.draft_value(cx);
        assert!(draft.contains("next request") && draft.contains("A git worktree"));
        assert!(!draft.contains("Codex reply"));
        assert!(draft.ends_with("another question"));
        assert_eq!(chat.turns().len(), 4);
    });
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
}

#[gpui::test]
fn terminal_opens_in_a_persistent_isolated_checkout(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.simulate_input("pending question");
    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("terminal-pane").is_some());
    assert!(w.debug_bounds("terminal-place").is_some());
    let cwd = chat.read_with(w, |chat, _| chat.working_directory());
    assert_ne!(cwd, root);
    assert_eq!(fs::read_to_string(cwd.join("module")).unwrap(), "base");
    click(w, "tool-back");
    chat.read_with(w, |chat, cx| {
        assert_eq!(
            chat.draft_field().unwrap().read(cx).value().as_ref(),
            "pending question"
        )
    });
    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    end_terminal(w);
    assert!(w.debug_bounds("tool-back").is_none());
    assert_eq!(chat.read_with(w, |chat, _| chat.working_directory()), cwd);
}

/// A shell that is still starting runs programs, and Globe asks before it ends those.
fn end_terminal(w: &mut gpui::VisualTestContext) {
    click(w, "terminal-end");
    if w.debug_bounds("terminal-end-anyway").is_some() {
        click(w, "terminal-end-anyway");
    }
}

fn run_and_exit(w: &mut gpui::VisualTestContext, command: &str) {
    w.simulate_input(command);
    w.simulate_keystrokes("enter ctrl-d");
    wait_for(w, "the shell exits after Ctrl+D", |w| {
        w.debug_bounds("terminal-exited").is_some()
    });
}

#[gpui::test]
fn a_terminal_restarts_on_the_branch_the_worktree_is_on(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    let cwd = chat.read_with(w, |chat, _| chat.working_directory());
    run_and_exit(w, "git branch --show-current > first");
    let branch = git(&cwd, &["branch", "--show-current"]);
    assert_eq!(
        fs::read_to_string(cwd.join("first")).unwrap().trim(),
        branch
    );

    git(&cwd, &["switch", "alternative"]);
    click(w, "terminal-restart");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert_eq!(chat.read_with(w, |chat, _| chat.thread.error()), None);
    run_and_exit(w, "git branch --show-current > restarted");
    assert_eq!(
        fs::read_to_string(cwd.join("restarted")).unwrap().trim(),
        "alternative"
    );
    // And the line under the composer says so.
    chat.read_with(w, |chat, _| {
        let tree = chat.thread.record().worktree().cloned().unwrap();
        assert_eq!(tree.branch, "alternative");
    });

    // Another repository in its place is refused.
    let mine = temp.path().join("mine");
    fs::rename(&cwd, &mine).unwrap();
    git(temp.path(), &["init", cwd.to_str().unwrap()]);
    click(w, "terminal-restart");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("terminal-pane").is_none());
    let error = chat.read_with(w, |chat, _| chat.thread.error()).unwrap();
    assert!(error.contains("no longer this thread’s copy"), "{error}");
}

#[gpui::test]
fn a_deleted_worktree_can_be_made_again(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    end_terminal(w);
    let cwd = chat.read_with(w, |chat, _| chat.working_directory());
    fs::remove_dir_all(&cwd).unwrap();
    assert!(w.debug_bounds("git-recreate").is_none());
    w.simulate_input("keep this draft");
    click(w, "terminal");
    wait(&chat, w, |chat| !chat.thread.busy());
    click(w, "git-recreate");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("git-recreate").is_none());
    assert!(w.debug_bounds("thread-error").is_none());
    assert_eq!(fs::read_to_string(cwd.join("module")).unwrap(), "base");
    // Changes leads to the same button.
    fs::remove_dir_all(&cwd).unwrap();
    click(w, "git-changes");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert!(w.debug_bounds("git-review").is_none());
    assert!(w.debug_bounds("git-recreate").is_some());
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.draft_value(cx), "keep this draft")
    });
}

#[gpui::test]
fn terminal_retry_and_restart_run_an_interactive_shell_in_a_non_git_project(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    let project = tempfile::tempdir().unwrap();
    let cwd = project.path().join("worktree ' $HOME");
    let worker = Worker::start(project.path().join("support"));
    let (_chat, w) = open(cx, Record::new(cwd.clone()), &worker);
    click(w, "terminal");
    assert!(w.debug_bounds("terminal-error").is_some());
    fs::create_dir(&cwd).unwrap();

    for name in ["first", "second"] {
        click(w, "terminal-restart");
        assert!(w.debug_bounds("terminal-error").is_none());
        assert!(w.debug_bounds("terminal-exited").is_none());
        run_and_exit(
            w,
            &format!("test -t 0 && test -t 1 && printf ready > {name}"),
        );
        assert_eq!(fs::read_to_string(cwd.join(name)).unwrap(), "ready");
    }
}

#[gpui::test]
fn a_lost_claude_fork_offers_start_fresh_before_handoff(cx: &mut TestAppContext) {
    use crate::history::Source;
    use globe_core::session::{ImportedItem, SessionId};
    use globe_engine::{engine::Engine, models::Model};
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let worker = Worker::start(temp.path().join("support"));
    let mut old = Record::new(temp.path().into());
    old.session.import_exchange("First".into(), "Done".into());
    old.sources.insert(
        0,
        Source {
            session: Some(SessionId::new("00000000-0000-4000-8000-000000000001")),
            reached: Some("00000000-0000-4000-8000-000000000031".into()),
            ..Source::default()
        },
    );
    old.session.import_turn(
        "Second".into(),
        [ImportedItem::Text("Partial answer".into())],
        Outcome::Interrupted,
    );
    old.sources.insert(1, Source::default());
    old.session
        .import_exchange("Try again".into(), "Done".into());
    let old = Thread::new(old, Some(worker.archive.clone()), Model::default());
    let branch = old.branch_off(2, &[]).unwrap();
    let engine = Engine::with_archive(Some(worker.archive.clone()));
    let record = branch.make(&engine, &git::Stop::default()).unwrap();
    assert!(record.forgets());
    let (chat, w) = open(cx, record, &worker);
    assert!(w.debug_bounds("handoff").is_some());
    let missing = include_str!("../../../../../fixtures/claude-code/resume-missing.jsonl");
    let program = replay_agent(temp.path(), missing);
    chat.update(w, |c, _| c.thread.use_program(program));
    click(w, "send");
    wait(&chat, w, |c| !c.thread.busy() && c.thread.agent().is_none());
    assert!(chat.read_with(w, |c, _| c.thread.read(Thread::session_lost)));
    assert!(w.debug_bounds("handoff").is_none());
    click(w, "fresh-session");
    click(w, "handoff");
    chat.read_with(w, |c, cx| {
        assert!(c.thread.record().resume(&c.thread.choice()).is_none());
        assert!(c.draft_value(cx).contains("Partial answer"));
        assert!(!c.thread.busy());
    });
}

#[gpui::test]
fn imported_chat_resumes_in_a_verified_worktree_or_offers_an_editable_handoff(
    cx: &mut TestAppContext,
) {
    use crate::history::{Origin, Source};
    use globe_core::session::SessionId;
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let linked = root.parent().unwrap().join("external");
    git(
        &root,
        &["worktree", "add", linked.to_str().unwrap(), "alternative"],
    );
    let target = globe_core::git::linked_target(&root, &linked, Some("alternative")).unwrap();
    assert!(globe_core::git::linked_target(&root, &linked, Some("wrong")).is_err());
    let storage = temp.path().join("storage");
    let worker = Worker::start(storage);
    let mut record = Record::new(root);
    record.origin = Some(Origin {
        t3: true,
        native_ids: vec![],
        updated_ms: 100,
        turns: 1,
        linked_root: Some(linked.clone()),
        branch: Some("alternative".into()),
    });
    let mut record = record.in_worktree(target.tree);
    record
        .session
        .import_exchange("Previous question".into(), "Previous answer".into());
    let id = "00000000-1111-4222-8333-444444444444";
    record.sources.insert(
        0,
        Source {
            model: Default::default(),
            session: Some(SessionId::new(id)),
            resolved: "sonnet".into(),
            ..Source::default()
        },
    );
    let claude = agent(temp.path());
    let replay = fs::read_to_string(&claude).unwrap();
    globe_testing::script(
        &claude,
        &replay.replace("set -eu", "set -eu\nprintf '%s\\n' \"$@\" > args"),
    );
    let (chat, w) = open(cx, record.clone(), &worker);
    chat.update(w, |chat, _| chat.thread.use_program(claude));
    assert!(w.debug_bounds("fresh-session").is_some());
    w.simulate_input("Continue");
    click(w, "send");
    wait(&chat, w, |chat| {
        !chat.thread.busy() && chat.thread.agent().is_none()
    });
    assert!(
        fs::read_to_string(linked.join("args"))
            .unwrap()
            .contains(&format!("--resume\n{id}\n"))
    );
    assert!(
        !fs::read_to_string(linked.join("module"))
            .unwrap()
            .contains("Previous question")
    );
    let (other, w) = open(cx, record, &worker);
    click(w, "fresh-session");
    w.simulate_input("Review this image");
    w.write_to_clipboard(super::pictures::copied());
    w.simulate_keystrokes("secondary-v");
    wait(&other, w, |chat| chat.pictures.list.len() == 1);
    click(w, "handoff");
    other.read_with(w, |chat, cx| {
        assert!(chat.thread.record().resume(&chat.thread.choice()).is_none());
        let draft = chat.draft_value(cx);
        assert!(draft.contains("Previous question") && draft.contains("Previous answer"));
        assert!(draft.ends_with("Review this image"));
        assert_eq!(chat.pictures.list.len(), 1);
        assert_eq!(chat.thread.record().draft_pictures, chat.pictures.list);
        assert!(!chat.thread.busy());
    });
}

#[gpui::test]
fn a_new_worktree_replaces_tools_opened_in_the_project_folder(cx: &mut TestAppContext) {
    use crate::history::{Origin, Source};
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let mut record = Record::new(root.clone());
    record.origin = Some(Origin {
        t3: true,
        native_ids: vec![],
        updated_ms: 100,
        turns: 1,
        linked_root: None,
        branch: None,
    });
    record
        .session
        .import_exchange("Previous question".into(), "Previous answer".into());
    record.sources.insert(
        0,
        Source {
            model: Default::default(),
            session: Some(globe_core::session::SessionId::new(
                "00000000-1111-4222-8333-444444444444",
            )),
            resolved: "sonnet".into(),
            ..Source::default()
        },
    );
    let (chat, w) = open(cx, record, &worker);
    chat.update(w, |c, _| c.thread.use_program(agent(temp.path())));
    click(w, "terminal");
    wait(&chat, w, |c| !c.thread.busy());
    click(w, "tool-back");
    click(w, "fresh-session");
    w.simulate_input("start over");
    click(w, "send");
    wait(&chat, w, |c| !c.thread.busy() && c.thread.agent().is_none());
    let checkout = chat.read_with(w, |c, _| c.working_directory());
    assert_ne!(checkout, root);

    click(w, "terminal");
    wait(&chat, w, |c| !c.thread.busy());
    w.simulate_input("touch opened-here");
    w.simulate_keystrokes("enter");
    wait_for(w, "the shell makes the file", |_| {
        [&root, &checkout]
            .iter()
            .any(|dir| dir.join("opened-here").exists())
    });
    assert!(!root.join("opened-here").exists());
    assert!(checkout.join("opened-here").exists());
    chat.update(w, |c, _| c.shutdown());
}

// Needs the system shell to be bash, for its login_shell option.
#[cfg(target_os = "macos")]
#[gpui::test]
fn terminal_is_a_login_shell_so_finder_launches_get_the_users_path(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(temp.path().into()), &worker);
    click(w, "terminal");
    wait(&chat, w, |c| !c.thread.busy());
    w.simulate_input("shopt login_shell > kind");
    w.simulate_keystrokes("enter");
    let file = temp.path().join("kind");
    wait_for(w, "the shell answers", |_| {
        fs::read_to_string(&file).is_ok_and(|kind| !kind.is_empty())
    });
    let kind = fs::read_to_string(file).unwrap();
    assert_eq!(kind.split_whitespace().last(), Some("on"));
    chat.update(w, |c, _| c.shutdown());
}

fn branch(chat: &crate::chat::Chat) -> Option<String> {
    let read = |t: &globe_engine::thread::Thread| t.branch_name().map(str::to_owned);
    chat.thread.read(read)
}

#[gpui::test]
fn a_threads_changes_come_into_the_project_with_one_question(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    git(&root, &["config", "user.name", "Mira"]);
    git(&root, &["config", "user.email", "mira@example.invalid"]);
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    // The project has an edit that the copy won't have.
    assert!(w.debug_bounds("left-behind").is_some());
    assert!(w.debug_bounds("bring-bar").is_none());
    chat.update(w, |chat, _| {
        chat.thread.use_program(agent(temp.path()));
    });
    w.simulate_input("a new line");
    click(w, "send");
    wait(&chat, w, |chat| {
        !chat.thread.busy() && chat.thread.agent().is_none()
    });

    // Nothing goes over the user's own edit.
    click(w, "bring-ask");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-text").is_some());
    assert!(w.debug_bounds("bring-confirm").is_none());
    click(w, "bring-cancel");
    // Whoever has read the changes needn't look for the button in the chat.
    click(w, "git-changes");
    wait_for(w, "the changes are listed", |w| {
        w.debug_bounds("git-add").is_some()
    });
    click(w, "git-add");
    w.run_until_parked();
    assert!(w.debug_bounds("git-review").is_none());
    assert!(w.debug_bounds("bring-text").is_some());
    click(w, "bring-cancel");
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );

    git(&root, &["restore", "module"]);
    // A test run left a key behind, which nobody would see among other files.
    let copy = chat.read_with(w, |chat, _| chat.working_directory());
    let key = copy.join(".env.local");
    fs::write(&key, "TOKEN=1").unwrap();
    click(w, "bring-ask");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-files").is_some());
    assert!(w.debug_bounds("bring-secrets").is_some());
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-confirm").is_some(), "Enter adds none");
    click(w, "bring-cancel");
    fs::remove_file(&key).unwrap();

    // Nor does it run a script that nobody read.
    git(&root, &["config", "core.hooksPath", ".husky"]);
    let hook = copy.join(".husky/pre-commit");
    fs::create_dir(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\n").unwrap();
    click(w, "bring-ask");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-runs").is_some());
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-confirm").is_some(), "Enter adds none");
    click(w, "bring-cancel");
    fs::remove_dir_all(hook.parent().unwrap()).unwrap();
    git(&root, &["config", "--unset", "core.hooksPath"]);

    click(w, "bring-ask");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-secrets").is_none());
    assert!(w.debug_bounds("bring-runs").is_none());
    // The question asks what changed, and the thread's name is a first answer.
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("Say more");
    click(w, "bring-confirm");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-show").is_some());
    let page = fs::read_to_string(root.join("module")).unwrap();
    assert!(page.contains("a new line"));
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "Say more");
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
    let outside = |w: &gpui::VisualTestContext| chat.read_with(w, |chat, _| chat.summary().outside);
    assert_eq!(outside(w), 0);

    // It isn't what they wanted, but they have edited it since. The way back stays.
    fs::write(root.join("module"), "edited").unwrap();
    click(w, "bring-undo");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-failed").is_some());
    git(&root, &["restore", "module"]);
    // The project goes back, and the thread keeps it.
    click(w, "bring-undo");
    w.run_until_parked();
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "Base");
    let page = fs::read_to_string(root.join("module")).unwrap();
    assert!(!page.contains("a new line"), "{page}");
    assert_eq!(outside(w), 1);
    click(w, "bring-ask");
    w.run_until_parked();
    click(w, "bring-confirm");
    w.run_until_parked();
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "Say more");
    click(w, "bring-close");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-bar").is_none(), "nothing is left");
    assert_eq!(outside(w), 0);
}

#[gpui::test]
fn a_conflict_offers_to_ask_the_agent(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    git(&root, &["restore", "module"]);
    git(&root, &["config", "user.name", "Mira"]);
    git(&root, &["config", "user.email", "mira@example.invalid"]);
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    chat.update(w, |chat, _| {
        chat.thread.use_program(agent(temp.path()));
    });
    w.simulate_input("a new line");
    click(w, "send");
    wait(&chat, w, |chat| {
        !chat.thread.busy() && chat.thread.agent().is_none()
    });
    // Another thread was faster.
    fs::write(root.join("module"), "from another thread").unwrap();
    git(&root, &["commit", "-qam", "Faster"]);
    let before = git(&root, &["rev-parse", "HEAD"]);
    click(w, "bring-ask");
    w.run_until_parked();
    click(w, "bring-confirm");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-failed").is_some());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
    click(w, "bring-resolve");
    w.run_until_parked();
    assert!(w.debug_bounds("bring-failed").is_none());
    let draft = chat.read_with(w, |chat, cx| chat.typed(cx));
    assert!(draft.starts_with("Merge main into this branch"), "{draft}");
}

#[gpui::test]
fn setup_runs_by_itself_in_a_new_worktree_once_the_user_says_so(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    fs::write(root.join(".env"), "PORT=80").unwrap();
    let worker = Worker::start(temp.path().join("support"));
    for wanted in [false, true] {
        let (chat, w) = open(cx, Record::new(root.clone()), &worker);
        chat.update(w, |chat, cx| {
            chat.environment.update(cx, |space, _| {
                space.setup = "cp \"$GLOBE_PROJECT/.env\" . && sleep 60".into();
                space.setup_worktrees = wanted;
            });
        });
        click(w, "terminal");
        wait(&chat, w, |chat| !chat.thread.busy());
        let cwd = chat.read_with(w, |chat, _| chat.working_directory());
        assert_ne!(cwd, root);
        assert_eq!(chat.read_with(w, |chat, _| chat.summary().commands), wanted);
        if wanted {
            wait_for(w, "Setup copies the file", |_| cwd.join(".env").exists());
            click(w, "tool-back");
            w.run_until_parked();
            click(w, "commands-note");
            wait_for(w, "Run to open", |w| {
                w.debug_bounds("run-setup-stop").is_some()
            });
            click(w, "run-setup-stop");
            wait_for(w, "Setup to stop", |w| {
                w.debug_bounds("run-setup").is_some()
            });
            assert!(!chat.read_with(w, |chat, _| chat.summary().commands));
        } else {
            pick(w, "run");
            wait_for(w, "the hint about .env", |w| {
                w.debug_bounds("run-lacks-env").is_some()
            });
            assert!(!cwd.join(".env").exists());
        }
        chat.update(w, |chat, _| chat.shutdown());
    }
}

fn move_to_worktree(chat: &Chat) {
    let create = Action::CreateWorktree {
        branch: "globe/mine".into(),
        base: None,
    };
    chat.thread.desk(create).unwrap();
}

fn save_actions(
    chat: &mut Chat,
    root: &Path,
    store: &Path,
    scripts: serde_json::Value,
    approved: usize,
    cx: &mut gpui::Context<Chat>,
) {
    use globe_core::runtime::repositories::actions::Approval;
    chat.environment.update(cx, |env, cx| {
        env.actions = serde_json::from_value(scripts).unwrap();
        env.automatic = env
            .actions
            .iter()
            .take(approved)
            .map(|s| Approval::new(root, s).unwrap())
            .collect();
        let data = serde_json::json!({"projects":[{"root":root,"profile":{"environment":env}}]});
        fs::write(store.join("spaces.json"), data.to_string()).unwrap();
        globe_testing::make_private(store.join("spaces.json"));
        cx.notify();
    });
}

fn handed_off<'a>(
    cx: &'a mut TestAppContext,
    worker: &Worker,
    project: &Path,
) -> (gpui::Entity<Chat>, &'a mut gpui::VisualTestContext, Target) {
    let mut record = Record::new(project.into());
    record.permissions = Permissions::Bypass;
    record
        .session
        .import_turn("Move".into(), [], Outcome::Interrupted);
    let root = worker.archive.worktree_root(&record);
    let tree = git::create(project, &root, "globe/handoff", None, &git::Stop::default()).unwrap();
    let (chat, w) = open(cx, record.in_worktree(tree), worker);
    wait(&chat, w, |chat| {
        chat.thread.engine().caught_up() && !chat.thread.busy()
    });
    let target = chat.read_with(w, |chat, _| chat.thread.read(Thread::target).unwrap());
    (chat, w, target)
}

#[gpui::test]
fn handoff_setup_queues_only_the_reviewed_background_actions_once(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let store = temp.path().join("support");
    let worker = Worker::start(store.clone());
    let (chat, w, target) = handed_off(cx, &worker, &root);
    let plan = chat.update(w, |chat, cx| {
        chat.environment.update(cx, |settings, _| {
            settings.setup_worktrees = true;
            settings.setup = "touch manual".into();
            settings.variables = "VALUE=reviewed".into();
        });
        save_actions(chat, &root, &store, serde_json::json!([
            {"name":"Init","command":"touch repeated","runOnWorktreeCreate":true,"async":false},
            {"name":"Watch","command":"printf '%s %s' \"$VALUE\" \"$T3_WORKTREE_BRANCH\" >> ran","runOnWorktreeCreate":true},
            {"name":"Clean","command":"touch cleanup","runOnSettle":true}
        ]), 3, cx);
        let plan = HandoffSetup::read(&store, &root).unwrap();
        let mut physical = target.clone();
        physical.root = target.root.canonicalize().unwrap();
        plan.pin_checkout(&physical).unwrap();
        Arc::new(plan)
    });
    chat.update(w, |chat, cx| {
        let mut changed = target.clone();
        changed.tree.start.push('0');
        assert!(
            chat.queue_handoff_setup(&changed, plan.clone(), cx)
                .is_err()
        );
        let grant = chat
            .environment
            .update(cx, |env, _| env.automatic.remove(0));
        assert!(chat.queue_handoff_setup(&target, plan.clone(), cx).is_err());
        chat.environment
            .update(cx, |env, _| env.automatic.push(grant));
        assert_eq!(
            chat.queue_handoff_setup(&target, plan.clone(), cx).unwrap(),
            1
        );
    });
    wait(&chat, w, |chat| !chat.summary().commands);
    chat.update(w, |chat, cx| {
        assert!(chat.queue_handoff_setup(&target, plan, cx).is_err());
    });
    assert_eq!(
        fs::read_to_string(target.root.join("ran")).unwrap(),
        "reviewed globe/handoff"
    );
    for name in ["manual", "repeated", "cleanup"] {
        assert!(!target.root.join(name).exists());
    }
    assert!(!root.join("ran").exists());
}

#[gpui::test]
fn handoff_setup_rechecks_the_saved_plan_and_thread_after_queueing(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    for change_thread in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = project(temp.path());
        let store = temp.path().canonicalize().unwrap().join("support");
        let worker = Worker::start(store.clone());
        let (chat, w, target) = handed_off(cx, &worker, &root);
        chat.update(w, |chat, cx| {
            save_actions(
                chat,
                &root,
                &store,
                serde_json::json!([
                    {"name":"Init","command":"true","runOnWorktreeCreate":true,"async":false},
                    {"name":"Watch","command":"touch launched","runOnWorktreeCreate":true}
                ]),
                2,
                cx,
            );
            let plan = Arc::new(HandoffSetup::read(&store, &root).unwrap());
            assert_eq!(chat.queue_handoff_setup(&target, plan, cx).unwrap(), 1);
            // Change the caller or just the saved blocking step before GPUI grants a slot.
            if change_thread {
                chat.thread
                    .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
                    .unwrap();
                chat.thread.engine().sync();
                return;
            }
            let path = store.join("spaces.json");
            let mut data: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            data["projects"][0]["profile"]["environment"]["actions"][0]["command"] = "false".into();
            fs::write(path, data.to_string()).unwrap();
        });
        wait(&chat, w, |chat| !chat.summary().commands);
        assert!(!target.root.join("launched").exists());
        click(w, "commands-note");
        wait_for(w, "failed setup", |w| {
            w.debug_bounds("worktree-actions").is_some()
        });
        click(w, "worktree-actions");
        wait_for(w, "setup error", |w| w.debug_bounds("run-status").is_some());
        chat.update(w, |chat, _| chat.shutdown());
    }
}

#[gpui::test]
fn handoff_setup_stops_on_settlement_or_a_revoked_plan(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    for settle in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = project(temp.path());
        let store = temp.path().canonicalize().unwrap().join("support");
        let worker = Worker::start(store.clone());
        let (chat, w, target) = handed_off(cx, &worker, &root);
        let plan = chat.update(w, |chat, cx| {
            save_actions(chat, &root, &store, serde_json::json!([
                {"name":"Init","command":"true","runOnWorktreeCreate":true,"async":false},
                {"name":"Watch","command":"touch started && sleep 60 && touch finished","runOnWorktreeCreate":true}
            ]), 2, cx);
            let plan = Arc::new(HandoffSetup::read(&store, &root).unwrap());
            assert_eq!(chat.queue_handoff_setup(&target, plan.clone(), cx).unwrap(), 1);
            plan
        });
        wait_for(w, "background setup", |_| {
            target.root.join("started").exists()
        });
        chat.update(w, |chat, cx| {
            if settle {
                chat.toggle_settled(cx);
            } else {
                chat.environment.update(cx, |env, cx| {
                    env.automatic.remove(0);
                    cx.notify();
                });
            }
        });
        wait(&chat, w, |chat| !chat.summary().commands);
        assert!(!target.root.join("finished").exists());
        assert!(w.debug_bounds("commands-note").is_some());
        chat.update(w, |chat, cx| {
            assert!(chat.queue_handoff_setup(&target, plan, cx).is_err());
            chat.shutdown();
        });
    }
}

#[gpui::test]
fn failing_setup_keeps_the_worktree_and_returns_the_unsent_prompt(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let store = temp.path().join("support");
    let worker = Worker::start(store.clone());
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    chat.update(w, |chat, cx| {
        chat.thread.use_program(agent(temp.path()));
        save_actions(chat, &root, &store, serde_json::json!([
            {"name":"Init","command":"touch partial && exit 9","runOnWorktreeCreate":true,"async":false},
            {"name":"Next","command":"touch next","runOnWorktreeCreate":true}
        ]), 2, cx);
    });
    w.simulate_input("First message");
    click(w, "send");
    wait(&chat, w, |chat| idle(&chat.thread));
    chat.read_with(w, |chat, cx| {
        let folder = chat.working_directory();
        assert_ne!(folder, root);
        assert!(folder.join("partial").exists());
        assert!(!folder.join("next").exists());
        assert_eq!(fs::read_to_string(folder.join("module")).unwrap(), "base");
        assert!(chat.thread.error().is_some_and(|why| why.contains("Init")));
        assert_eq!(chat.typed(cx), "First message");
    });
    assert!(!root.join("partial").exists());
}

#[gpui::test]
fn settling_a_main_checkout_stops_a_manual_action_without_running_cleanup(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let store = temp.path().join("support");
    let worker = Worker::start(store.clone());
    let record = Record::new_in_workspace(root.clone(), WorkspaceChoice::Project);
    let (chat, w) = open(cx, record, &worker);
    chat.update(w, |chat, cx| {
        save_actions(
            chat,
            &root,
            &store,
            serde_json::json!([
                {"name":"Clean","command":"touch cleanup","runOnSettle":true},
                {"name":"Watch","command":"touch running && sleep 60","stopOnSettle":true}
            ]),
            1,
            cx,
        );
    });
    w.simulate_input("Work in this checkout");
    pick(w, "run");
    wait_for(w, "Run panel", |w| w.debug_bounds("t3-scripts").is_some());
    click(w, "t3-scripts");
    wait_for(w, "saved actions", |w| {
        w.debug_bounds("t3-script-1").is_some()
    });
    click(w, "t3-script-1");
    w.run_until_parked();
    click(w, "script-run");
    wait_for(w, "Watch to start", |_| root.join("running").exists());
    chat.update(w, |chat, cx| {
        chat.toggle_settled(cx);
        assert!(chat.thread.settled());
    });
    wait(&chat, w, |chat| !chat.summary().commands);
    assert!(!root.join("cleanup").exists());
    assert!(w.debug_bounds("script-run").is_some());
}

#[gpui::test]
fn worktree_commands_expose_stop_and_failed_cleanup_output(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let store = temp.path().join("support");
    let worker = Worker::start(store.clone());
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.simulate_input("Work in a copy");
    chat.update(w, |chat, cx| {
        chat.keep_draft(cx);
        save_actions(
            chat,
            &root,
            &store,
            serde_json::json!([
                {"name":"Watch","command":"sleep 60","runOnWorktreeCreate":true},
                {"name":"Clean","command":"printf reason && exit 7","runOnSettle":true}
            ]),
            2,
            cx,
        );
        move_to_worktree(chat);
    });
    wait(&chat, w, |chat| {
        !chat.thread.busy() && chat.summary().commands
    });
    pick(w, "run");
    wait_for(w, "worktree actions", |w| {
        w.debug_bounds("worktree-actions").is_some()
    });
    click(w, "worktree-actions");
    wait_for(w, "running action", |w| {
        w.debug_bounds("worktree-stop-0").is_some()
    });
    click(w, "worktree-stop-0");
    wait(&chat, w, |chat| !chat.summary().commands);
    chat.update(w, |chat, cx| {
        chat.toggle_settled(cx);
        assert!(chat.thread.settled());
    });
    wait(&chat, w, |chat| !chat.summary().commands);
    if w.debug_bounds("worktree-actions").is_some() {
        click(w, "worktree-actions");
        w.run_until_parked();
    }
    assert!(w.debug_bounds("run-log").is_some());
    click(w, "worktree-stop-0");
    w.run_until_parked();
    assert!(w.debug_bounds("worktree-actions").is_none());
    assert!(w.debug_bounds("run-save").is_some());
}

#[gpui::test]
fn reopening_or_revoking_cancels_running_and_queued_cleanup(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let store = temp.path().join("support");
    let worker = Worker::start(store.clone());
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    let scripts = serde_json::json!([
        {"name":"First","command":"printf x >> began && sleep 30 && touch finished","runOnSettle":true},
        {"name":"Second","command":"touch second","runOnSettle":true}
    ]);
    w.simulate_input("Work in a copy");
    chat.update(w, |chat, cx| {
        chat.keep_draft(cx);
        save_actions(chat, &root, &store, scripts.clone(), 2, cx);
        move_to_worktree(chat);
    });
    wait(&chat, w, |chat| !chat.thread.busy());
    let folder = chat.read_with(w, |chat, _| chat.working_directory());
    for (started, revoke) in [("x", false), ("xx", true)] {
        chat.update(w, |chat, cx| chat.toggle_settled(cx));
        wait_for(w, "first cleanup action", |_| {
            fs::read_to_string(folder.join("began")).as_deref().ok() == Some(started)
        });
        chat.update(w, |chat, cx| {
            if revoke {
                save_actions(chat, &root, &store, scripts.clone(), 0, cx);
            } else {
                chat.toggle_settled(cx);
            }
        });
        wait(&chat, w, |chat| !chat.summary().commands);
        assert!(!folder.join("finished").exists());
        assert!(!folder.join("second").exists());
    }
    chat.update(w, |chat, _| chat.shutdown());
}

#[gpui::test]
fn approved_worktree_actions_start_stop_and_run_once_per_settlement(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let store = temp.path().join("support");
    let worker = Worker::start(store.clone());
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    let actions = json!([
        {"name":"Init","command":"touch ready","runOnWorktreeCreate":true,"async":false},
        {"name":"Watch","command":"test -f ready && printf %s \"$T3_WORKTREE_BRANCH\" > running && sleep 60","runOnWorktreeCreate":true,"stopOnSettle":true},
        {"name":"Cleanup","command":"printf ok >> settled","runOnSettle":true},
        {"name":"Unapproved","command":"touch unapproved","runOnSettle":true,"runOnWorktreeCreate":true}
    ]);
    w.simulate_input("Keep this thread");
    chat.update(w, |chat, cx| {
        chat.keep_draft(cx);
        save_actions(chat, &root, &store, actions, 3, cx);
        move_to_worktree(chat);
    });
    wait(&chat, w, |chat| !chat.thread.busy());
    let cwd = chat.read_with(w, |chat, _| chat.working_directory());
    assert!(cwd.join("ready").exists());
    assert!(chat.read_with(w, |chat, _| chat.summary().commands));
    wait_for(w, "Watch to start", |_| {
        fs::read_to_string(cwd.join("running")).as_deref().ok() == Some("globe/mine")
    });
    for expected in ["ok", "okok"] {
        chat.update(w, |chat, cx| {
            chat.toggle_settled(cx);
            assert!(chat.thread.settled());
        });
        wait(&chat, w, |chat| !chat.summary().commands);
        assert_eq!(fs::read_to_string(cwd.join("settled")).unwrap(), expected);
        chat.update(w, |chat, cx| {
            chat.toggle_settled(cx);
            assert!(!chat.thread.settled());
        });
    }
    assert!(!cwd.join("unapproved").exists());
    assert!(!root.join("settled").exists());
    chat.update(w, |chat, _| chat.shutdown());
}

#[gpui::test]
fn setup_that_ran_by_itself_does_not_keep_a_thread_open(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    // Beside the project, because a new file in the copy is work to keep.
    let go = temp.path().join("go");
    let setup = globe_testing::until(&format!("'{}'", go.display()));
    chat.update(w, |chat, cx| {
        chat.environment.update(cx, |space, _| {
            space.setup = setup;
            space.setup_worktrees = true;
        });
        move_to_worktree(chat);
    });
    let settles = |w: &mut gpui::VisualTestContext| {
        chat.update(w, |chat, cx| chat.settle_if_idle(u64::MAX, cx))
    };
    wait(&chat, w, |chat| chat.summary().commands);
    assert!(!settles(w), "Setup still runs");
    fs::write(go, "").unwrap();
    wait(&chat, w, |chat| !chat.summary().commands);
    pick(w, "run");
    // The folder is checked first, and until then the composer has the keyboard.
    wait_for(w, "Run to open", |w| w.debug_bounds("run-save").is_some());
    w.simulate_input("true;");
    assert!(!settles(w), "an edit isn't saved");
    click(w, "run-save");
    assert!(settles(w));
}

/// Such as one that a phone started. By the time somebody looks, the agent works
/// in the folder, or has for days.
#[gpui::test]
fn a_thread_that_moved_unseen_offers_setup_and_does_not_run_it(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let archive = worker.archive.clone();
    let (view, w) = cx.add_window_view(move |w, cx| {
        let chat = cx.new(|cx| Chat::new(Record::new(root), Some(archive), cx));
        chat.update(cx, |chat, cx| {
            chat.environment.update(cx, |space, _| {
                space.setup = "touch ready".into();
                space.setup_worktrees = true;
            });
            move_to_worktree(chat);
            while chat.thread.busy() {
                std::thread::sleep(Duration::from_millis(5));
            }
            chat.draft_focus(w, cx).focus(w, cx);
        });
        Root::new(chat, w, cx)
    });
    let chat = view.read_with(w, |r, _| r.view().clone().downcast::<Chat>().unwrap());
    w.simulate_resize(size(px(740.), px(520.)));
    wait_for(w, "the offer", |w| {
        w.debug_bounds("commands-note").is_some()
    });
    let summary = chat.read_with(w, |chat, _| chat.summary());
    assert!(!summary.commands);
    let ready = chat.read_with(w, |chat, _| chat.working_directory().join("ready"));
    click(w, "commands-note");
    wait_for(w, "Run", |w| w.debug_bounds("run-missed").is_some());
    assert!(!ready.exists());
    click(w, "run-setup");
    wait_for(w, "Setup", |w| {
        ready.exists() && w.debug_bounds("run-setup").is_some()
    });
    assert!(w.debug_bounds("run-missed").is_none());
    click(w, "tool-back");
    w.run_until_parked();
    assert!(w.debug_bounds("commands-note").is_none());
}

#[gpui::test]
fn a_new_name_of_the_branch_that_changes_finds_is_the_threads(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    chat.update(w, |chat, _| move_to_worktree(chat));
    wait(&chat, w, |chat| !chat.thread.busy());
    click(w, "git-changes");
    wait(&chat, w, |chat| !chat.thread.busy());
    let cwd = chat.read_with(w, |chat, _| chat.working_directory());
    git(&cwd, &["branch", "-m", "tidy/name"]);
    click(w, "git-refresh");
    wait(&chat, w, |chat| {
        branch(chat).as_deref() == Some("tidy/name")
    });
    assert!(w.debug_bounds("git-review").is_some());
}

/// Adding the same work to the project as well would bring it in twice.
#[gpui::test]
fn a_thread_with_a_pull_request_goes_on_there(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let worker = Worker::start(temp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(temp.path())));
    w.simulate_input("Change it");
    w.simulate_keystrokes("enter");
    wait(&chat, w, |c| {
        c.thread.read(|t| t.target().is_some()) && begun(c)
    });
    let copy = chat.read_with(w, |c, _| c.working_directory());
    fs::write(copy.join("module"), "new").unwrap();
    fs::write(copy.join("release"), "").unwrap();
    wait(&chat, w, |c| !c.thread.busy());
    wait_for(w, "the bar", |w| w.debug_bounds("bring-ask").is_some());
    // The pull request has all of it, so nothing here is left to add or to push.
    git(&copy, &["add", "-A"]);
    git(&copy, &["commit", "-qm", "Work"]);
    let head = git(&copy, &["rev-parse", "HEAD"]);

    let note = |stage: Stage, checks: Checks, w: &mut gpui::VisualTestContext| {
        let pull = PullRequest {
            number: 7,
            stage,
            checks,
            head: head.clone(),
        };
        chat.read_with(w, |chat, _| {
            let _ = chat.thread.desk(Action::NotePull(Some(pull)));
        });
        w.run_until_parked();
        let to_review = chat.read_with(w, |chat, _| chat.summary().to_review());
        let shown = ["bring-ask", "bring-pull", "bring-fix", "bring-settle"];
        // Changes and the command bar go by the same.
        let can = chat.read_with(w, |chat, _| chat.can_bring());
        assert_eq!(can, w.debug_bounds("bring-ask").is_some());
        (shown.map(|id| w.debug_bounds(id).is_some()), to_review)
    };
    let [add, open_it, fix, settle] = [0, 1, 2, 3].map(|on| std::array::from_fn(|i| i == on));
    assert_eq!(note(Stage::Open, Checks::Running, w), (open_it, false));
    assert_eq!(note(Stage::Merged, Checks::Passed, w), (settle, false));
    // One that was given up has nothing to say about the work.
    assert_eq!(note(Stage::Closed, Checks::None, w), (add, true));
    let failed = Checks::Failed(vec!["test".into(), "li\u{202e}nt".into()]);
    let (shown, to_review) = note(Stage::Open, failed, w);
    assert_eq!(shown, [false, open_it[1], fix[2], false]);
    assert!(to_review);
    click(w, "bring-fix");
    w.run_until_parked();
    chat.read_with(w, |chat, cx| {
        let draft = chat.draft_value(cx).to_string();
        assert!(
            draft.contains("pull request #7 failed: test, li"),
            "{draft}"
        );
        assert!(!draft.contains('\u{202e}'), "it is written out");
    });
}
