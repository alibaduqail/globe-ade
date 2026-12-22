use super::{Chat, Record, Worker, click, open, wait};
use crate::chat::Changed;
use globe_core::{runtime::Update, session::Event};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use std::{cell::Cell, fs, os::unix::fs::PermissionsExt, path::Path};

#[gpui::test]
fn mentions_text_attachments_and_effort_stay_in_the_draft(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let path = tmp.path().join("notes here.md");
    fs::write(&path, "remember this").unwrap();
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    w.simulate_resize(size(px(448.), px(484.)));
    w.simulate_input("Check @not");
    w.run_until_parked();
    assert!(w.debug_bounds("mention-0").is_some());
    w.simulate_keystrokes("enter");
    chat.read_with(w, |c, cx| {
        assert_eq!(
            c.draft.as_ref().unwrap().read(cx).value().as_ref(),
            r#"Check @"notes here.md" "#
        )
    });
    click(w, "attach");
    w.simulate_path_prompt_response(|opts| {
        assert!(opts.files && opts.multiple && !opts.directories);
        Some(vec![path])
    });
    w.run_until_parked();
    click(w, "effort");
    click(w, "effort-high");
    chat.read_with(w, |c, cx| {
        assert!(
            c.draft
                .as_ref()
                .unwrap()
                .read(cx)
                .value()
                .contains("remember this")
        );
        assert_eq!(c.effort.as_deref(), Some("high"));
        assert!(c.record.session.turns().is_empty());
    });
    assert!(w.debug_bounds("send").unwrap().right() <= px(448.));
}

fn program(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("replay");
    let mut script = String::from(
        "#!/bin/sh\nset -eu\nwhile IFS= read -r line; do\nprintf '%s\\n' \"$line\" >> prompts\nwhile ! test -f release; do sleep 0.02; done\n",
    );
    for line in include_str!("../../../../../fixtures/claude-code/text.jsonl").lines() {
        let step: serde_json::Value = serde_json::from_str(line).unwrap();
        if step["dir"] == "out" {
            script.push_str(&format!(
                "printf '%s\\n' '{}'\n",
                step["msg"].to_string().replace('\'', "'\\''")
            ));
        }
    }
    script.push_str("done\n");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[gpui::test]
fn queued_turns_wait_for_success_and_keep_the_new_draft(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    for pause in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let worker = Worker::start(tmp.path().join("support"));
        let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
        chat.update(w, |c, _| c.executable = Some(program(tmp.path())));
        w.simulate_input("first");
        click(w, "send");
        wait(&chat, w, |c| c.can_queue() || !c.busy());
        w.simulate_input("second");
        click(w, "queue");
        assert!(w.debug_bounds("queue-bar").is_some());
        if pause {
            click(w, "effort");
            click(w, "effort-low");
        } else {
            w.simulate_input("third");
            w.simulate_keystrokes("enter");
        }
        w.simulate_input("unsent");
        fs::write(tmp.path().join("release"), "").unwrap();
        wait(&chat, w, |c| !c.busy());
        let lines = fs::read_to_string(tmp.path().join("prompts")).unwrap();
        chat.read_with(w, |c, cx| {
            assert_eq!(
                c.draft.as_ref().unwrap().read(cx).value().as_ref(),
                "unsent"
            )
        });
        if pause {
            assert_eq!(lines.lines().count(), 1);
            click(w, "queue-edit");
            chat.read_with(w, |c, cx| {
                assert!(
                    c.draft
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .value()
                        .contains("second")
                )
            });
        } else {
            assert_eq!(lines.lines().count(), 3);
            assert!(lines.lines().nth(1).unwrap().contains("second"));
            assert!(lines.lines().nth(2).unwrap().contains("third"));
        }
        assert!(w.debug_bounds("queue-bar").is_none());
        chat.update(w, |c, _| c.shutdown());
    }
}

#[gpui::test]
fn failed_turn_leaves_followup_for_review(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let script = program(tmp.path());
    let source = fs::read_to_string(&script)
        .unwrap()
        .replace("sleep 0.02; done", "sleep 0.02; done\nexit 5");
    fs::write(&script, source).unwrap();
    chat.update(w, |c, _| c.executable = Some(script));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, |c| c.can_queue() || !c.busy());
    w.simulate_input("follow-up");
    click(w, "queue");
    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| c.agent.is_none());
    assert!(w.debug_bounds("queue-resume").is_some());
    assert_eq!(
        fs::read_to_string(tmp.path().join("prompts"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    click(w, "queue-remove");
    assert!(w.debug_bounds("queue-bar").is_none());
}

#[gpui::test]
fn changing_the_space_model_during_checkout_never_redirects_a_prompt(cx: &mut TestAppContext) {
    check_submission(cx, false);
}

#[gpui::test]
fn changing_the_space_model_during_checkout_never_redirects_a_queued_prompt(
    cx: &mut TestAppContext,
) {
    check_submission(cx, true);
}

fn check_submission(cx: &mut TestAppContext, queued: bool) {
    use crate::{chat::Changed, models::Model};
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = super::worktrees::project(tmp.path());
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    chat.update(w, |c, _| c.executable = Some(program(tmp.path())));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, |c| c.can_queue() || !c.busy());
    let cwd = chat.read_with(w, |c, _| c.working_directory());
    if !queued {
        fs::write(cwd.join("release"), "").unwrap();
        wait(&chat, w, |c| !c.busy());
    }
    click(w, "choose-model");
    click(w, "model-inherit");
    w.simulate_input("private follow-up");
    // Change the profile just as validation starts, without racing the Git worker.
    let change = w.update(|_, cx| {
        cx.subscribe(&chat, |chat, _: &Changed, cx| {
            chat.update(cx, |c, cx| {
                if c.checkout.preparing.is_some() {
                    c.set_space_default(
                        Model {
                            id: Some("opus".into()),
                            ..Default::default()
                        },
                        cx,
                    );
                }
            });
        })
    });
    if queued {
        click(w, "queue");
        fs::write(cwd.join("release"), "").unwrap();
    } else {
        click(w, "send");
    }
    wait(&chat, w, |c| !c.busy());
    drop(change);
    let prompts = || fs::read_to_string(cwd.join("prompts")).unwrap();
    assert_eq!(prompts().lines().count(), 1);
    if queued {
        click(w, "queue-edit");
    }
    chat.read_with(w, |c, cx| {
        assert_eq!(c.model().id.as_deref(), Some("opus"));
        assert_eq!(
            c.draft.as_ref().unwrap().read(cx).value().trim(),
            "private follow-up"
        );
    });
    click(w, "send");
    wait(&chat, w, |c| !c.busy());
    assert_eq!(prompts().lines().count(), 2);
    assert!(
        prompts()
            .lines()
            .nth(1)
            .unwrap()
            .contains("private follow-up")
    );
    chat.update(w, |c, _| c.shutdown());
}

fn queue_behind_a_running_turn<'a>(
    cx: &'a mut TestAppContext,
    temp: &Path,
    worker: &Worker,
) -> (Entity<Chat>, &'a mut VisualTestContext) {
    let root = super::worktrees::project(temp);
    let (chat, w) = open(cx, Record::new(root), worker);
    chat.update(w, |c, _| c.executable = Some(program(temp)));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, |c| c.can_queue() || !c.busy());
    w.simulate_input("deploy once");
    click(w, "queue");
    (chat, w)
}

#[gpui::test]
fn a_cli_exit_during_the_worktree_check_sends_the_followup_once(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = queue_behind_a_running_turn(cx, tmp.path(), &worker);
    let cwd = chat.read_with(w, |c, _| c.working_directory());
    let exited = Cell::new(false);
    let watch = w.update(|window, cx| {
        let window = window.window_handle();
        cx.subscribe(&chat, move |chat, _: &Changed, cx| {
            let c = chat.read(cx);
            if c.queue.sending && c.checkout.preparing.is_some() && !exited.replace(true) {
                cx.defer(move |cx| {
                    window
                        .update(cx, |_, w, cx| {
                            chat.update(cx, |c, cx| {
                                assert!(c.checkout.preparing.is_some());
                                let exit = Event::ProcessExited { code: Some(0) };
                                c.receive(std::iter::once(Update::Event(exit)), w, cx);
                            })
                        })
                        .unwrap();
                });
            }
        })
    });
    fs::write(cwd.join("release"), "").unwrap();
    wait(&chat, w, |c| c.turns().len() == 2 && !c.busy());
    drop(watch);
    assert!(w.debug_bounds("queue-bar").is_none());
    let prompts = fs::read_to_string(cwd.join("prompts")).unwrap();
    assert_eq!(prompts.matches("deploy once").count(), 1);
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn stop_reaches_the_agent_while_a_tool_is_opening(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = queue_behind_a_running_turn(cx, tmp.path(), &worker);
    let pressed = Cell::new(false);
    let watch = w.update(|_, cx| {
        cx.subscribe(&chat, move |chat, _: &Changed, cx| {
            chat.update(cx, |c, cx| {
                if c.checkout.preparing.is_some() && !pressed.replace(true) {
                    c.stop(cx);
                }
            });
        })
    });
    click(w, "files");
    wait(&chat, w, |c| c.checkout.preparing.is_none());
    drop(watch);
    chat.read_with(w, |c, _| assert!(c.stopping && c.queue.paused));
    assert!(w.debug_bounds("tool-back").is_none());
    chat.update(w, |c, _| c.shutdown());
}
