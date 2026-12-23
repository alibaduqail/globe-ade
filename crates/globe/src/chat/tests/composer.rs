use super::{Chat, Record, Worker, click, open, wait};
use crate::{chat::Changed, history::History};
use globe_core::{
    runtime::Update,
    session::{Command, Event, Outcome},
};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};
use std::{cell::Cell, fs, os::unix::fs::PermissionsExt, path::Path};

#[gpui::test]
fn a_mention_and_the_panel_leave_the_draft_alone(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let storage = tmp.path().join("support");
    let mut worker = Worker::start(storage.clone());
    fs::write(tmp.path().join("notes here.md"), "remember this").unwrap();
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    w.simulate_resize(size(px(448.), px(484.)));
    w.simulate_input("Check @not");
    w.run_until_parked();
    assert!(w.debug_bounds("mention-0").is_some());
    w.simulate_keystrokes("enter");
    let draft = r#"Check @"notes here.md" "#;
    chat.read_with(w, |c, cx| assert_eq!(c.draft_value(cx).as_ref(), draft));
    click(w, "choose-model");
    click(w, "model-sonnet");
    click(w, "effort-max");
    w.simulate_keystrokes("escape");
    w.simulate_input("now");
    chat.read_with(w, |c, cx| {
        assert_eq!(c.draft_value(cx), format!("{draft}now"));
        assert_eq!(c.level(cx).as_deref(), Some("max"));
        assert!(c.record.session.turns().is_empty());
    });

    // Reopening the chat keeps both choices.
    worker.finish();
    let saved = History::new(storage).load(tmp.path()).unwrap().remove(0);
    let (chat, w) = open(cx, saved, &worker);
    chat.read_with(w, |c, cx| {
        assert_eq!(c.model(cx).id.as_deref(), Some("sonnet"));
        assert_eq!(c.level(cx).as_deref(), Some("max"));
    });
}

#[gpui::test]
fn a_narrow_row_drops_the_name_of_the_level_first(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (_chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    for (width, named) in [(740., true), (448., true), (330., false), (200., false)] {
        w.simulate_resize(size(px(width), px(484.)));
        w.run_until_parked();
        let pill = w.debug_bounds("choose-model").unwrap();
        let send = w.debug_bounds("send").unwrap();
        assert!(pill.right() < send.left(), "{width}");
        assert!(send.right() <= px(width), "{width}");
        assert_eq!(w.debug_bounds("effort-level").is_some(), named, "{width}");
    }
}

#[gpui::test]
fn one_button_sends_stops_or_queues(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.executable = Some(program(tmp.path())));
    let buttons = |w: &mut VisualTestContext| {
        w.run_until_parked();
        ["send", "stop", "queue"].map(|name| w.debug_bounds(name).is_some())
    };
    assert_eq!(buttons(w), [true, false, false]);
    click(w, "send");
    assert_eq!(buttons(w), [true, false, false]);
    w.simulate_input("first");
    let place = w.debug_bounds("send").unwrap();
    click(w, "send");
    wait(&chat, w, |c| c.can_queue() || !c.busy());
    assert_eq!(buttons(w), [false, true, false]);
    assert_eq!(w.debug_bounds("stop").unwrap(), place);
    w.simulate_input("second");
    assert_eq!(buttons(w), [false, true, true]);
    assert_eq!(w.debug_bounds("queue").unwrap(), place);
    let stop = w.debug_bounds("stop").unwrap();
    assert!(stop.right() < place.left() && stop.size.width < place.size.width);
    click(w, "queue");
    assert_eq!(buttons(w), [false, true, false]);
    click(w, "stop");
    chat.read_with(w, |c, _| assert!(c.stopping));
    w.simulate_input("third");
    assert_eq!(buttons(w), [false, true, false]);
    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| !c.busy());
    assert_eq!(buttons(w), [true, false, false]);
    chat.update(w, |c, _| c.shutdown());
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
            click(w, "choose-model");
            click(w, "effort-low");
            w.simulate_keystrokes("escape");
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
    // An imported chat can have turns and still follow its space.
    let named = |id: &str| Model {
        id: Some(id.into()),
        ..Default::default()
    };
    chat.update(w, |c, cx| {
        c.record.model = None;
        c.default_model = named("sonnet");
        cx.notify();
    });
    w.simulate_input("private follow-up");
    // Change the profile just as validation starts, without racing the Git worker.
    let change = w.update(|_, cx| {
        cx.subscribe(&chat, move |chat, _: &Changed, cx| {
            chat.update(cx, |c, cx| {
                if c.checkout.preparing.is_some() {
                    c.set_space_default(named("opus"), cx);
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
        assert_eq!(c.model(cx).id.as_deref(), Some("opus"));
        assert_eq!(c.draft_value(cx).trim(), "private follow-up");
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

#[gpui::test]
fn claude_runs_the_model_and_effort_named_on_the_button(cx: &mut TestAppContext) {
    use crate::{
        history::Source,
        models::{self, Model},
    };
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let named = |id: &str| Model {
        id: Some(id.into()),
        ..Model::default()
    };
    // A new chat runs the CLI's own setting. A chat with a reply stays on the model that wrote it.
    // A level the model does not take gives way to the model's own, and one that nobody has
    // reported is neither shown nor passed on.
    for (model, answered_by, chosen, id, name, effort) in [
        (
            Model::default(),
            None,
            None,
            "fable",
            "Fable 5.2",
            Some("high"),
        ),
        (
            Model::default(),
            None,
            Some("max"),
            "fable",
            "Fable 5.2",
            Some("max"),
        ),
        (
            Model::default(),
            Some("claude-sonnet-5-6"),
            None,
            "sonnet",
            "Sonnet 5.6",
            Some("medium"),
        ),
        (
            Model::default(),
            Some("claude-no-longer-listed"),
            None,
            "fable",
            "Fable 5.2",
            Some("high"),
        ),
        (
            named("claude-opus-4-6"),
            None,
            Some("xhigh"),
            "claude-opus-4-6",
            "Opus 4.6",
            Some("medium"),
        ),
        (named("haiku"), None, None, "haiku", "Haiku 5.5", None),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let worker = Worker::start(tmp.path().join("support"));
        let mut record = Record::new(tmp.path().into());
        record.model = Some(model);
        record.effort = chosen.map(String::from);
        if let Some(resolved) = answered_by {
            record
                .session
                .import_exchange("before".into(), "reply".into());
            record.sources.insert(
                0,
                Source {
                    model: Model::default(),
                    session: None,
                    resolved: resolved.into(),
                },
            );
        }
        let (chat, w) = open(cx, record, &worker);
        let script = program(tmp.path());
        let source = fs::read_to_string(&script)
            .unwrap()
            .replace("set -eu", "set -eu\nprintf '%s\\n' \"$@\" > args");
        fs::write(&script, source).unwrap();
        fs::write(tmp.path().join("release"), "").unwrap();
        chat.update(w, |c, _| c.executable = Some(script));
        chat.read_with(w, |c, cx| {
            assert_eq!(models::name(&c.model(cx), cx), name);
            assert_eq!(c.level(cx).as_deref(), effort);
        });
        assert_eq!(w.debug_bounds("effort-level").is_some(), effort.is_some());
        w.simulate_input("go");
        click(w, "send");
        wait(&chat, w, |c| !c.busy());
        let args = fs::read_to_string(tmp.path().join("args")).unwrap();
        assert!(args.contains(&format!("--model\n{id}\n")), "{args}");
        match effort {
            Some(level) => assert!(args.contains(&format!("--effort\n{level}\n")), "{args}"),
            None => assert!(!args.contains("--effort"), "{args}"),
        }
        chat.update(w, |c, _| {
            assert_eq!(c.record.model.as_ref().unwrap().id.as_deref(), Some(id));
            c.shutdown();
        });
    }
}

#[gpui::test]
fn codex_runs_the_effort_named_on_the_button(cx: &mut TestAppContext) {
    use crate::{accounts::Provider, models::Model};
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    for (chosen, effort) in [(None, "xhigh"), (Some("persistent"), "persistent")] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let worker = Worker::start(root.join("support"));
        let mut record = Record::new(root.clone());
        record.model = Some(Model {
            provider: Provider::Codex,
            ..Model::default()
        });
        let (chat, w) = open(cx, record, &worker);
        let program = super::worktrees::codex(&root, &root, "gpt-6.2-sol");
        chat.update(w, |c, _| c.executable = Some(program));
        if let Some(level) = chosen {
            click(w, "choose-model");
            assert_eq!(level, "persistent");
            click(w, "effort-persistent");
            w.simulate_keystrokes("escape");
        }
        chat.read_with(w, |c, cx| assert_eq!(c.level(cx).as_deref(), Some(effort)));
        w.simulate_input("go");
        click(w, "send");
        wait(&chat, w, |c| !c.busy());
        let wire = fs::read_to_string(root.join("codex-input")).unwrap();
        let turn: serde_json::Value = serde_json::from_str(wire.lines().last().unwrap()).unwrap();
        assert_eq!(turn["params"]["model"], "gpt-6.2-sol");
        assert_eq!(turn["params"]["effort"], effort);
        chat.update(w, |c, _| c.shutdown());
    }
}

#[gpui::test]
fn a_level_reported_late_does_not_hold_back_a_queued_prompt(cx: &mut TestAppContext) {
    use crate::{accounts::Provider, models::Catalog};
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let set = |w: &mut VisualTestContext, level: Option<&str>| {
        w.update(|_, cx| {
            let catalog = cx.global_mut::<Catalog>();
            let mut groups = catalog.groups().to_vec();
            groups.retain(|group| group.provider == Provider::Claude);
            for entry in &mut groups[0].entries {
                entry.level = level.map(String::from);
            }
            catalog.accept(Provider::Claude, Ok(groups));
        });
    };
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    set(w, None);
    chat.update(w, |c, _| c.executable = Some(program(tmp.path())));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, |c| c.can_queue() || !c.busy());
    w.simulate_input("second");
    click(w, "queue");
    set(w, Some("high"));
    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| !c.busy());
    let prompts = fs::read_to_string(tmp.path().join("prompts")).unwrap();
    assert_eq!(prompts.lines().count(), 2);
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn the_picker_stays_inside_a_small_window_and_closes_without_a_choice(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    for (width, height) in [(1000., 700.), (430., 300.), (330., 260.)] {
        w.simulate_resize(size(px(width), px(height)));
        w.run_until_parked();
        let button = w.debug_bounds("choose-model").unwrap();
        click(w, "choose-model");
        let panel = w.debug_bounds("model-picker").unwrap();
        assert!(panel.left() >= px(0.) && panel.right() <= px(width));
        assert!(panel.top() >= px(0.) && panel.bottom() <= px(height));
        if width > 700. {
            assert_eq!(panel.left(), button.left());
        }
        if height > 400. {
            assert!(panel.bottom() <= button.top());
            // A second click on the button closes it.
            click(w, "choose-model");
        } else {
            w.simulate_click(gpui::point(px(3.), px(3.)), Default::default());
        }
        assert!(w.debug_bounds("model-picker").is_none());
        click(w, "choose-model");
        w.simulate_keystrokes("escape");
        assert!(w.debug_bounds("model-picker").is_none());
        chat.read_with(w, |c, _| assert!(c.record.model.is_none()));
    }
}

#[gpui::test]
fn stop_pressed_during_one_reply_leaves_the_next_one_running(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let feed = |w: &mut VisualTestContext, events: Vec<Event>| {
        w.update(|window, cx| chat.update(cx, |c, cx| c.feed(events, window, cx)));
        w.run_until_parked();
    };
    let prompt = |text: &str| Event::Sent(Command::Prompt(text.into()));
    let done = Event::TurnFinished {
        outcome: Outcome::Completed,
    };
    feed(w, vec![prompt("First")]);
    let stop = w.debug_bounds("stop").unwrap().center();
    w.simulate_mouse_down(stop, MouseButton::Left, Modifiers::default());
    feed(w, vec![done, prompt("Second")]);
    assert!(w.debug_bounds("stop").unwrap().contains(&stop));
    w.simulate_mouse_up(stop, MouseButton::Left, Modifiers::default());
    chat.read_with(w, |c, _| assert!(!c.queue.paused));
    click(w, "stop");
    chat.read_with(w, |c, _| assert!(c.queue.paused));
}
