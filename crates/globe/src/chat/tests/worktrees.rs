use super::{History, Record, Worker, click, open, wait};
use gpui::{TestAppContext, px, size};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn git(path: &Path, args: &[&str]) -> String {
    let out = Command::new("/usr/bin/git")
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
        .output()
        .expect("run fixture Git");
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

fn project(temp: &Path) -> PathBuf {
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

fn agent(temp: &Path) -> PathBuf {
    let program = temp.join("replay");
    let mut script =
        String::from("#!/bin/sh\nset -eu\nIFS= read -r line\nprintf '%s\\n' \"$line\" >> module\n");
    for line in include_str!("../../../../../fixtures/claude-code/text.jsonl").lines() {
        let step: serde_json::Value = serde_json::from_str(line).expect("recorded exchange");
        if step["dir"] == "out" {
            let msg = step["msg"].to_string().replace('\'', "'\\''");
            script.push_str(&format!("printf '%s\\n' '{msg}'\n"));
        }
    }
    fs::write(&program, script).expect("fixture");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).expect("executable");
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
        chat.update(w, |chat, _| chat.executable = Some(mock.clone()));
        w.simulate_input(text);
        click(w, "send");
        wait(&chat, w, |chat| !chat.busy() && chat.agent.is_none());
        let path = chat.read_with(w, |chat, _| {
            assert_eq!(chat.badge().0, "Done", "{:?}", chat.error);
            assert!(chat.branch_name().unwrap().starts_with("globe/"));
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
    chat.update(w, |chat, _| chat.executable = Some(mock));
    w.simulate_input("resumed edit");
    click(w, "send");
    wait(&chat, w, |c| !c.busy() && c.agent.is_none());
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
    wait(&chat, w, |c| !c.busy());
    chat.read_with(w, |chat, cx| {
        assert!(chat.error.is_some());
        assert_eq!(chat.draft.read(cx).value(), "must not reach project");
        assert_eq!(chat.turns().len(), 2);
    });
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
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
    w.simulate_keystrokes("cmd-a");
    w.simulate_input("feature/small");
    click(w, "git-create");
    wait(&chat, w, |chat| !chat.busy());
    chat.read_with(w, |chat, _| {
        assert_eq!(
            chat.branch_name(),
            Some("feature/small"),
            "{:?}",
            chat.error
        );
        assert_eq!(
            chat.record.worktree.as_ref().unwrap().base.as_deref(),
            Some("alternative")
        );
    });
    click(w, "git-changes");
    w.run_until_parked();
    assert!(w.debug_bounds("git-empty").is_some());
    click(w, "git-back");
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.draft.read(cx).value(), "unfinished draft")
    });
    assert!(w.debug_bounds("send").is_some());
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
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
    wait(&chat, w, |chat| !chat.busy());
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
        assert_eq!(chat.draft.read(cx).value(), "keep this draft");
        assert_eq!(chat.working_directory(), root);
    });
}

#[gpui::test]
fn cancelling_a_queued_prompt_keeps_the_checkout_and_never_starts_the_agent(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let storage = temp.path().join("support");
    let mut worker = Worker::start(storage.clone());
    let (chat, w) = open(cx, Record::new(root.clone()), &worker);
    w.simulate_input("do not send");
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.submit_to(agent(temp.path()), window, cx);
            chat.stop(cx);
        });
    });
    wait(&chat, w, |chat| !chat.busy());
    chat.read_with(w, |chat, cx| {
        assert!(chat.agent.is_none());
        assert!(chat.branch_name().is_some());
        assert_eq!(chat.draft.read(cx).value(), "do not send");
        assert_eq!(
            fs::read_to_string(chat.working_directory().join("module")).unwrap(),
            "base"
        );
    });
    click(w, "archive");
    worker.finish();
    let record = History::new(storage).load(&root).unwrap().remove(0);
    assert!(record.archived && record.worktree.is_some());
    assert!(record.session.turns().is_empty());
}
