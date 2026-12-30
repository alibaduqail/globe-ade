use super::{Chat, Record, Worker, begun, click, finish, open, wait};
use crate::{
    accounts::Provider,
    chat::Changed,
    history::History,
    models::{Catalog, Model},
};
use globe_core::{
    runtime::{Permissions, Update},
    session::{Command, Event, Outcome},
};
use globe_engine::thread::{Action, Message};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};
use std::{cell::Cell, fs, path::Path};

#[gpui::test]
fn the_composer_pastes_and_copies_multiline_text_without_sending(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let text = "First line\n  second line 🍊";
    w.simulate_input("replace me");
    w.write_to_clipboard(gpui::ClipboardItem::new_string(text.into()));
    w.simulate_keystrokes("secondary-a secondary-v");
    w.run_until_parked();
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.draft_value(cx).as_ref(), text);
        assert!(chat.turns().is_empty());
    });
    w.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some(text)
    );
    worker.finish();
}

/// The host keeps a draft in memory while the disk is full, and the window has read an
/// older one from there.
#[gpui::test]
fn a_newer_draft_of_the_host_takes_the_place_of_the_saved_one(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let arrives = |w: &mut VisualTestContext, text: &str| {
        w.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                let newer = Action::KeepDraft(text.to_owned().into());
                chat.thread.desk(newer).unwrap();
                chat.hear(window, cx);
            });
        });
        w.run_until_parked();
        chat.read_with(w, |chat, cx| chat.draft_value(cx).to_string())
    };
    assert_eq!(arrives(w, "What was typed last"), "What was typed last");
    w.simulate_input(" and more");
    w.run_until_parked();
    // From here on, what is on screen is the newest.
    assert_eq!(
        arrives(w, "Something older"),
        "What was typed last and more"
    );
    worker.finish();
}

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
        assert_eq!(
            c.thread
                .read(|t| t.level(cx.global::<Catalog>()))
                .as_deref(),
            Some("max")
        );
        assert!(c.thread.record().session.turns().is_empty());
    });

    // Reopening the chat keeps both choices.
    finish(&mut worker, &chat, w);
    let saved = History::new(storage).load(tmp.path()).unwrap().remove(0);
    let (chat, w) = open(cx, saved, &worker);
    chat.read_with(w, |c, cx| {
        assert_eq!(c.model(cx).id.as_deref(), Some("sonnet"));
        assert_eq!(
            c.thread
                .read(|t| t.level(cx.global::<Catalog>()))
                .as_deref(),
            Some("max")
        );
    });
}

#[gpui::test]
fn a_narrow_row_drops_the_name_of_the_level_first(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (_chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    for (width, named) in [(740., true), (448., false), (330., false), (200., false)] {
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
fn a_git_composer_keeps_compare_clear_of_the_model_and_send_controls(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = super::worktrees::project(tmp.path());
    let worker = Worker::start(tmp.path().join("support"));
    let (_chat, w) = open(cx, Record::new(root), &worker);
    super::wait_for(w, "comparison control", |w| {
        w.debug_bounds("compare-models").is_some()
    });
    for width in [740., 448., 330., 200.] {
        w.simulate_resize(size(px(width), px(600.)));
        w.run_until_parked();
        let model = w.debug_bounds("choose-model").unwrap();
        let permissions = w.debug_bounds("choose-permissions").unwrap();
        let compare = w.debug_bounds("compare-models").unwrap();
        let send = w.debug_bounds("send").unwrap();
        assert!(model.right() < permissions.left(), "{width}");
        assert!(permissions.right() < compare.left(), "{width}");
        assert!(compare.right() <= px(width), "{width}");
        assert!(
            compare.right() < send.left() || compare.bottom() <= send.top(),
            "{width}"
        );
    }
}

#[gpui::test]
fn sharing_can_be_enabled_on_a_resumable_chat_and_revoked_after_an_insert(cx: &mut TestAppContext) {
    use crate::history::Source;
    use globe_core::session::SessionId;
    use globe_engine::thread::Thread;

    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let worker = Worker::start(dir.path().join("support"));
    let mut record = Record::new(dir.path().into());
    for (index, prompt) in ["one", "two"].into_iter().enumerate() {
        record
            .session
            .import_exchange(prompt.into(), format!("answer {index}"));
        record.sources.insert(
            index,
            Source {
                model: Model::default(),
                session: Some(SessionId::new("00000000-1111-4222-8333-444444444444")),
                resolved: "sonnet".into(),
                ..Source::default()
            },
        );
    }
    let (chat, w) = open(cx, record, &worker);
    let sharing = |w: &VisualTestContext| {
        chat.read_with(w, |chat, _| chat.thread.read(Thread::shares_history))
    };
    assert!(!sharing(w));
    assert!(w.debug_bounds("handoff").is_none());
    click(w, "handoff-toggle");
    assert!(sharing(w));
    w.simulate_input("next question");
    click(w, "choose-model");
    w.simulate_input("astra");
    click(w, "model-gpt-6.3-astra");
    w.simulate_keystrokes("escape");
    click(w, "handoff");
    let draft = chat.read_with(w, |chat, cx| chat.typed(cx));
    assert!(draft.contains("answer 0") && draft.contains("answer 1"));
    assert!(draft.ends_with("next question"));
    click(w, "handoff-toggle");
    assert!(!sharing(w));
    w.simulate_input(" with edits");
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), format!("{draft} with edits"));
        assert_eq!(chat.turns().len(), 2);
    });
}

#[gpui::test]
fn one_button_sends_stops_or_queues(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    let buttons = |w: &mut VisualTestContext| {
        w.run_until_parked();
        ["send", "stop", "queue"].map(|name| w.debug_bounds(name).is_some())
    };
    assert_eq!(buttons(w), [true, false, false]);
    click(w, "send");
    assert_eq!(buttons(w), [true, false, false]);
    w.simulate_input("first");
    let middle = w.debug_bounds("send").unwrap();
    click(w, "send");
    wait(&chat, w, begun);
    assert_eq!(buttons(w), [false, true, false]);
    // The first message leaves the middle of the page, so a second click there does
    // nothing. From then on the button stays where it is.
    let place = w.debug_bounds("stop").unwrap();
    assert!(place.top() > middle.bottom());
    w.simulate_input("second");
    assert_eq!(buttons(w), [false, true, true]);
    assert_eq!(w.debug_bounds("queue").unwrap(), place);
    let stop = w.debug_bounds("stop").unwrap();
    assert!(stop.right() < place.left() && stop.size.width < place.size.width);
    click(w, "queue");
    assert_eq!(buttons(w), [false, true, false]);
    click(w, "stop");
    chat.read_with(w, |c, _| assert!(c.thread.stopping()));
    w.simulate_input("third");
    assert_eq!(buttons(w), [false, true, false]);
    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| !c.thread.busy());
    assert_eq!(buttons(w), [true, false, false]);
    chat.update(w, |c, _| c.shutdown());
}

pub(super) fn program(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("replay");
    let mut script = format!(
        "#!/bin/sh\nset -eu\nwhile IFS= read -r line; do\nprintf '%s\\n' \"$line\" >> prompts\n{}\n",
        globe_testing::until("release")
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
    globe_testing::script(&path, &script);
    path
}

#[gpui::test]
fn queued_turns_wait_for_success_and_keep_the_new_draft(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    // A linked window can see the previous reply finish before the next
    // queued prompt starts. Wait for the queue to drain or deliberately pause.
    let settled = |c: &Chat| {
        c.thread
            .read(|t| !t.busy() && (t.queue().is_empty() || t.queue().paused()))
    };
    for (pause, draft) in [
        (false, "unsent"),
        (true, "unsent"),
        (false, "second"),
        (false, "second\n\nNew details"),
        (true, "second topic"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let worker = Worker::start(tmp.path().join("support"));
        let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
        chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
        w.simulate_input("first");
        click(w, "send");
        wait(&chat, w, begun);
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
        w.simulate_input(draft);
        fs::write(tmp.path().join("release"), "").unwrap();
        wait(&chat, w, settled);
        let lines = fs::read_to_string(tmp.path().join("prompts")).unwrap();
        chat.read_with(w, |c, cx| {
            assert_eq!(c.draft_field().unwrap().read(cx).value().as_ref(), draft)
        });
        if pause {
            assert_eq!(lines.lines().count(), 1);
            send_queued_as_selected_now(w);
            wait(&chat, w, settled);
            let lines = fs::read_to_string(tmp.path().join("prompts")).unwrap();
            assert!(lines.lines().nth(1).unwrap().contains("second"));
        } else {
            assert_eq!(lines.lines().count(), 3);
            assert!(lines.lines().nth(1).unwrap().contains("second"));
            assert!(lines.lines().nth(2).unwrap().contains("third"));
        }
        assert!(w.debug_bounds("queue-bar").is_none());
        chat.read_with(w, |c, _| c.thread.drain_saves());
        let saved = History::new(tmp.path().join("support"))
            .load(tmp.path())
            .unwrap();
        assert_eq!(saved[0].draft, draft);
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
    let released = globe_testing::until("release");
    let source = fs::read_to_string(&script)
        .unwrap()
        .replace(&released, &format!("{released}\nexit 5"));
    globe_testing::script(&script, &source);
    chat.update(w, |c, _| c.thread.use_program(script));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, begun);
    w.simulate_input("follow-up");
    click(w, "queue");
    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| c.thread.agent().is_none());
    assert!(w.debug_bounds("queue-resume").is_some());
    assert_eq!(
        fs::read_to_string(tmp.path().join("prompts"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    click(w, "queue-remove-0");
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
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = super::worktrees::project(tmp.path());
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, begun);
    let cwd = chat.read_with(w, |c, _| c.working_directory());
    if !queued {
        fs::write(cwd.join("release"), "").unwrap();
        wait(&chat, w, |c| !c.thread.busy());
    }
    // An imported chat can have turns and still follow its space.
    let named = |id: &str| Model {
        id: Some(id.into()),
        ..Default::default()
    };
    chat.update(w, |c, cx| {
        c.thread.desk_with(|t| t.record_mut().model = None);
        c.thread.desk_with(|t| t.set_default(named("sonnet")));
        cx.notify();
    });
    w.simulate_input("private follow-up");
    // Change the profile just as validation starts, without racing the Git worker.
    let steps = chat.read_with(w, |c, _| c.thread.engine().hold_steps());
    let change = w.update(|_, cx| {
        cx.subscribe(&chat, move |chat, _: &Changed, cx| {
            chat.update(cx, |c, cx| {
                if c.thread.preparing().is_some() {
                    c.set_space_default(named("opus"), cx);
                    steps.close();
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
    wait(&chat, w, |c| !c.thread.busy());
    drop(change);
    let prompts = || fs::read_to_string(cwd.join("prompts")).unwrap();
    assert_eq!(prompts().lines().count(), 1);
    chat.read_with(w, |c, cx| {
        assert_eq!(c.model(cx).id.as_deref(), Some("opus"));
        let back = if queued { "" } else { "private follow-up" };
        assert_eq!(c.draft_value(cx).as_ref(), back);
    });
    if queued {
        send_queued_as_selected_now(w);
    } else {
        click(w, "send");
    }
    wait(&chat, w, |c| !c.thread.busy());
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

/// A queued message waits when the selection moved on. Saving it again takes the new one.
fn send_queued_as_selected_now(w: &mut VisualTestContext) {
    assert!(w.debug_bounds("queue-resume").is_none());
    click(w, "queue-edit-0");
    w.simulate_keystrokes("enter");
    click(w, "queue-resume");
}

fn queue_behind_a_running_turn<'a>(
    cx: &'a mut TestAppContext,
    temp: &Path,
    worker: &Worker,
) -> (Entity<Chat>, &'a mut VisualTestContext) {
    let root = super::worktrees::project(temp);
    let (chat, w) = open(cx, Record::new(root), worker);
    chat.update(w, |c, _| c.thread.use_program(program(temp)));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, begun);
    w.simulate_input("deploy once");
    click(w, "queue");
    (chat, w)
}

/// Resume would send it a second time, so the user has to know.
#[gpui::test]
fn a_prompt_that_was_going_out_in_a_crash_says_that_it_may_have_gone(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let support = tmp.path().join("support");
    let worker = Worker::start(support.clone());
    let (chat, w) = queue_behind_a_running_turn(cx, tmp.path(), &worker);
    let note = "queue-may-have-gone";
    assert!(w.debug_bounds("queue-bar").is_some() && w.debug_bounds(note).is_none());
    let cwd = chat.read_with(w, |c, _| c.working_directory());
    let steps = chat.read_with(w, |c, _| c.thread.engine().hold_steps());
    fs::write(cwd.join("release"), "").unwrap();
    wait(&chat, w, |c| c.thread.queue().sending());
    assert!(w.debug_bounds(note).is_none());
    let project = chat.read_with(w, |c, _| c.thread.record().project);
    chat.read_with(w, |c, _| c.thread.drain_saves());

    // What the next Globe reads if this one dies now.
    let left = History::new(support).load(&project).unwrap().remove(0);
    let (again, v) = open(w, left, &worker);
    assert!(again.read_with(v, |c, _| c.thread.queue().paused()));
    assert!(v.debug_bounds("queue-bar").is_some() && v.debug_bounds(note).is_some());
    steps.close();
}

#[gpui::test]
fn a_cli_exit_during_the_worktree_check_sends_the_followup_once(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = queue_behind_a_running_turn(cx, tmp.path(), &worker);
    let cwd = chat.read_with(w, |c, _| c.working_directory());
    let steps = chat.read_with(w, |c, _| c.thread.engine().hold_steps());
    let exited = Cell::new(false);
    let watch = w.update(|window, cx| {
        let window = window.window_handle();
        let steps = steps.clone();
        cx.subscribe(&chat, move |chat, _: &Changed, cx| {
            let c = chat.read(cx);
            if c.thread.queue().sending() && c.thread.preparing().is_some() && !exited.replace(true)
            {
                let steps = steps.clone();
                cx.defer(move |cx| {
                    window
                        .update(cx, |_, w, cx| {
                            chat.update(cx, |c, cx| {
                                assert!(c.thread.preparing().is_some());
                                let exit = Event::ProcessExited { code: Some(0) };
                                c.receive(std::iter::once(Update::Event(exit)), w, cx);
                                steps.close();
                            })
                        })
                        .unwrap();
                });
            }
        })
    });
    fs::write(cwd.join("release"), "").unwrap();
    wait(&chat, w, |c| c.turns().len() == 2 && !c.thread.busy());
    drop(watch);
    assert!(steps.is_closed(), "the agent never exited during the check");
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
    let steps = chat.read_with(w, |c, _| c.thread.engine().hold_steps());
    let pressed = Cell::new(false);
    let watch = w.update(|_, cx| {
        let steps = steps.clone();
        cx.subscribe(&chat, move |chat, _: &Changed, cx| {
            chat.update(cx, |c, cx| {
                if c.thread.preparing().is_some() && !pressed.replace(true) {
                    c.stop(cx);
                    steps.close();
                }
            });
        })
    });
    click(w, "files");
    wait(&chat, w, |c| c.thread.preparing().is_none());
    drop(watch);
    chat.read_with(w, |c, _| {
        assert!(c.thread.stopping() && c.thread.queue().paused())
    });
    assert!(w.debug_bounds("tool-back").is_none());
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn claude_runs_the_model_and_effort_named_on_the_button(cx: &mut TestAppContext) {
    use crate::{history::Source, models};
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
                    ..Source::default()
                },
            );
        }
        let (chat, w) = open(cx, record, &worker);
        let script = program(tmp.path());
        let source = fs::read_to_string(&script)
            .unwrap()
            .replace("set -eu", "set -eu\nprintf '%s\\n' \"$@\" > args");
        globe_testing::script(&script, &source);
        fs::write(tmp.path().join("release"), "").unwrap();
        chat.update(w, |c, _| c.thread.use_program(script));
        chat.read_with(w, |c, cx| {
            assert_eq!(models::name(&c.model(cx), cx), name);
            assert_eq!(
                c.thread
                    .read(|t| t.level(cx.global::<Catalog>()))
                    .as_deref(),
                effort
            );
        });
        assert_eq!(w.debug_bounds("effort-level").is_some(), effort.is_some());
        w.simulate_input("go");
        click(w, "send");
        wait(&chat, w, |c| !c.thread.busy());
        let args = fs::read_to_string(tmp.path().join("args")).unwrap();
        assert!(args.contains(&format!("--model\n{id}\n")), "{args}");
        match effort {
            Some(level) => assert!(args.contains(&format!("--effort\n{level}\n")), "{args}"),
            None => assert!(!args.contains("--effort"), "{args}"),
        }
        chat.update(w, |c, _| {
            assert_eq!(
                c.thread.record().model.as_ref().unwrap().id.as_deref(),
                Some(id)
            );
            c.shutdown();
        });
    }
}

#[gpui::test]
fn codex_runs_the_effort_named_on_the_button(cx: &mut TestAppContext) {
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
        chat.update(w, |c, _| c.thread.use_program(program));
        if let Some(level) = chosen {
            click(w, "choose-model");
            assert_eq!(level, "persistent");
            click(w, "effort-persistent");
            w.simulate_keystrokes("escape");
        }
        chat.read_with(w, |c, cx| {
            assert_eq!(
                c.thread
                    .read(|t| t.level(cx.global::<Catalog>()))
                    .as_deref(),
                Some(effort)
            )
        });
        w.simulate_input("go");
        click(w, "send");
        wait(&chat, w, |c| !c.thread.busy());
        let wire = fs::read_to_string(root.join("codex-input")).unwrap();
        let turn: serde_json::Value = serde_json::from_str(wire.lines().last().unwrap()).unwrap();
        assert_eq!(turn["params"]["model"], "gpt-6.2-sol");
        assert_eq!(turn["params"]["effort"], effort);
        chat.update(w, |c, _| c.shutdown());
    }
}

#[gpui::test]
fn a_level_reported_late_does_not_hold_back_a_queued_prompt(cx: &mut TestAppContext) {
    use crate::models::Catalog;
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
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, begun);
    w.simulate_input("second");
    click(w, "queue");
    set(w, Some("high"));
    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| !c.thread.busy());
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
        chat.read_with(w, |c, _| assert!(c.thread.record().model.is_none()));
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
    chat.read_with(w, |c, _| assert!(!c.thread.queue().paused()));
    click(w, "stop");
    chat.read_with(w, |c, _| assert!(c.thread.queue().paused()));
}

/// Like [`program`], and keeps the arguments of each launch in `args`.
fn recorded_program(dir: &Path) -> std::path::PathBuf {
    let path = program(dir);
    let script = fs::read_to_string(&path).unwrap();
    let script = script.replace("set -eu", "set -eu\nprintf '%s\\n' \"$@\" >> args");
    globe_testing::script(&path, &script);
    path
}

fn permissions(chat: &Entity<Chat>, w: &VisualTestContext) -> Permissions {
    chat.read_with(w, |c, _| c.thread.record().permissions)
}

/// The mode each launch of [`recorded_program`] was given, and whether it resumed.
fn launches(dir: &Path) -> Vec<(String, bool)> {
    let args = fs::read_to_string(dir.join("args")).unwrap();
    let mut launches: Vec<(String, bool)> = Vec::new();
    let mut words = args.lines();
    while let Some(word) = words.next() {
        match word {
            "--permission-mode" => launches.push((words.next().unwrap().into(), false)),
            "--resume" => launches.last_mut().unwrap().1 = true,
            _ => {}
        }
    }
    launches
}

fn choose(w: &mut VisualTestContext, row: &'static str) {
    click(w, "choose-permissions");
    click(w, row);
    w.run_until_parked();
    // Asked once in each thread.
    if w.debug_bounds("bypass-yes").is_some() {
        click(w, "bypass-yes");
    }
    assert!(w.debug_bounds("permissions-menu").is_none());
}

fn send(chat: &Entity<Chat>, w: &mut VisualTestContext, text: &str) {
    w.simulate_input(text);
    click(w, "send");
    wait(chat, w, |c| !c.thread.busy());
}

#[gpui::test]
fn a_thread_can_change_its_permissions_after_the_first_prompt(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let storage = tmp.path().join("support");
    let mut worker = Worker::start(storage.clone());
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    fs::write(tmp.path().join("release"), "").unwrap();
    chat.update(w, |c, _| c.thread.use_program(recorded_program(tmp.path())));
    send(&chat, w, "one");

    // The button stays, and the idle agent doesn't outlive the mode it started with.
    w.simulate_input("two");
    choose(w, "permissions-auto");
    assert_eq!(permissions(&chat, w), Permissions::Auto);
    // The menu gives the keyboard back to the draft, which it left alone.
    w.simulate_input("!");
    chat.read_with(w, |c, cx| {
        assert!(c.thread.agent().is_none());
        assert_eq!(c.draft_value(cx).as_ref(), "two!");
    });
    send(&chat, w, "");
    choose(w, "permissions-bypass");
    send(&chat, w, "three");
    chat.update(w, |c, _| c.shutdown());
    finish(&mut worker, &chat, w);

    // Reopening keeps the last choice.
    let worker = Worker::start(storage.clone());
    let saved = History::new(storage).load(tmp.path()).unwrap().remove(0);
    let (chat, w) = open(cx, saved, &worker);
    assert!(w.debug_bounds("choose-permissions").is_some());
    assert_eq!(permissions(&chat, w), Permissions::Bypass);
    chat.update(w, |c, _| c.thread.use_program(tmp.path().join("replay")));
    send(&chat, w, "four");
    choose(w, "permissions-manual");
    send(&chat, w, "five");

    let expected = [
        ("manual", false),
        ("auto", true),
        ("bypassPermissions", true),
        ("bypassPermissions", true),
        ("manual", true),
    ];
    assert_eq!(
        launches(tmp.path()),
        expected.map(|(m, r)| (m.to_owned(), r))
    );
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn a_new_mode_leaves_the_running_reply_alone_and_pauses_the_queue(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(recorded_program(tmp.path())));
    choose(w, "permissions-bypass");
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, begun);
    w.simulate_input("second");
    click(w, "queue");
    assert!(w.debug_bounds("permissions-next").is_none());

    choose(w, "permissions-manual");
    assert_eq!(permissions(&chat, w), Permissions::Manual);
    // The reply goes on under Bypass, and the button says the new mode comes next.
    assert!(w.debug_bounds("permissions-next").is_some());
    chat.read_with(w, |c, _| {
        assert!(c.thread.busy() && c.thread.agent().is_some());
        assert!(c.thread.queue().paused());
    });
    // A narrow pane still says so.
    w.simulate_resize(size(px(330.), px(484.)));
    w.run_until_parked();
    assert!(w.debug_bounds("permissions-label").is_none());
    assert!(w.debug_bounds("permissions-next").is_some());
    w.simulate_resize(size(px(740.), px(520.)));

    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| !c.thread.busy());
    assert!(w.debug_bounds("permissions-next").is_none());
    // The queued prompt was written for Bypass, so it waits.
    let prompts = fs::read_to_string(tmp.path().join("prompts")).unwrap();
    assert_eq!(prompts.lines().count(), 1);
    assert!(w.debug_bounds("queue-bar").is_some());
    assert!(w.debug_bounds("queue-resume").is_none());
    chat.read_with(w, |c, _| assert!(c.thread.agent().is_none()));

    send_queued_as_selected_now(w);
    wait(&chat, w, |c| !c.thread.busy());
    let expected = [("bypassPermissions", false), ("manual", true)];
    assert_eq!(
        launches(tmp.path()),
        expected.map(|(m, r)| (m.to_owned(), r))
    );
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn codex_receives_the_permissions_of_the_thread(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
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
    let approval = serde_json::json!({"granular": {
        "mcp_elicitations": true,
        "request_permissions": false,
        "rules": false,
        "sandbox_approval": false,
        "skill_approval": false
    }});
    let script = fs::read_to_string(&program)
        .unwrap()
        .replace("readOnly", "dangerFullAccess")
        .replace(
            r#""approvalPolicy":"untrusted""#,
            &format!(r#""approvalPolicy":{approval}"#),
        );
    globe_testing::script(&program, &script);
    chat.update(w, |c, _| c.thread.use_program(program));
    choose(w, "permissions-bypass");
    w.simulate_input("go");
    click(w, "send");
    wait(&chat, w, |c| !c.thread.busy());
    let wire = fs::read_to_string(root.join("codex-input")).unwrap();
    let turn: serde_json::Value = serde_json::from_str(wire.lines().last().unwrap()).unwrap();
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["sandboxPolicy"]["type"], "dangerFullAccess");
    assert_eq!(turn["params"]["approvalPolicy"], approval);
    assert_eq!(turn["params"]["approvalsReviewer"], "user");
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn the_permissions_menu_closes_without_a_choice_and_works_from_the_keyboard(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    // The label goes in a narrow pane, and the button and its menu stay inside the window.
    for (width, height, labelled) in [
        (1000., 700., true),
        (740., 520., true),
        (448., 484., true),
        (330., 300., false),
        (200., 300., false),
    ] {
        w.simulate_resize(size(px(width), px(height)));
        w.run_until_parked();
        let button = w.debug_bounds("choose-permissions").unwrap();
        assert!(w.debug_bounds("choose-model").unwrap().right() < button.left());
        assert!(button.right() < w.debug_bounds("send").unwrap().left());
        assert_eq!(
            w.debug_bounds("permissions-label").is_some(),
            labelled,
            "{width}"
        );
        if width < 300. {
            continue;
        }
        for close in 0..3 {
            click(w, "choose-permissions");
            let menu = w.debug_bounds("permissions-menu").unwrap();
            assert!(
                menu.left() >= px(0.) && menu.right() <= px(width),
                "{width}"
            );
            assert!(menu.top() >= px(0.) && menu.bottom() <= button.top());
            match close {
                0 => w.simulate_keystrokes("escape"),
                1 => click(w, "choose-permissions"),
                _ => w.simulate_click(gpui::point(px(3.), px(3.)), Default::default()),
            }
            assert!(w.debug_bounds("permissions-menu").is_none(), "{close}");
            assert_eq!(permissions(&chat, w), Permissions::Manual);
        }
    }
    click(w, "choose-permissions");
    w.simulate_keystrokes("down down down enter");
    assert_eq!(permissions(&chat, w), Permissions::Auto);
    w.simulate_input("typed");
    chat.read_with(w, |c, cx| {
        assert_eq!(c.draft_value(cx).as_ref(), "typed");
        assert!(!c.untouched());
    });
}

#[gpui::test]
fn bypass_asks_once_in_each_thread_before_it_turns_on(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let marked = |w: &mut VisualTestContext| chat.read_with(w, |c, _| c.summary().bypass);

    // Neither closing the question nor its first answer turns it on.
    for no in ["escape", "enter", "down down enter"] {
        click(w, "choose-permissions");
        click(w, "permissions-bypass");
        w.run_until_parked();
        assert!(w.debug_bounds("bypass-warning").is_some());
        assert_eq!(permissions(&chat, w), Permissions::Manual);
        w.simulate_keystrokes(no);
        w.run_until_parked();
        // Enter alone answers nothing.
        w.simulate_keystrokes("escape");
        assert!(w.debug_bounds("permissions-menu").is_none(), "{no}");
        assert_eq!(permissions(&chat, w), Permissions::Manual, "{no}");
    }
    // The second click of a double click lands on nothing that says yes.
    click(w, "choose-permissions");
    let row = w.debug_bounds("permissions-bypass").unwrap().center();
    w.simulate_click(row, Modifiers::default());
    w.run_until_parked();
    w.simulate_click(row, Modifiers::default());
    w.run_until_parked();
    assert_eq!(permissions(&chat, w), Permissions::Manual);
    w.simulate_keystrokes("escape");
    assert!(!marked(w));

    click(w, "choose-permissions");
    w.simulate_keystrokes("down down down down enter");
    w.run_until_parked();
    w.simulate_keystrokes("down enter");
    w.run_until_parked();
    assert_eq!(permissions(&chat, w), Permissions::Bypass);
    assert!(marked(w));
    // The keyboard is back in the draft, and the same thread doesn't ask again.
    w.simulate_input("typed");
    assert_eq!(
        chat.read_with(w, |c, cx| c.draft_value(cx).to_string()),
        "typed"
    );
    choose(w, "permissions-manual");
    click(w, "choose-permissions");
    click(w, "permissions-bypass");
    w.run_until_parked();
    assert_eq!(permissions(&chat, w), Permissions::Bypass);
}

#[gpui::test]
fn permissions_that_change_during_the_worktree_check_hold_the_prompt_back(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = super::worktrees::project(tmp.path());
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    w.simulate_input("careful");
    let steps = chat.read_with(w, |c, _| c.thread.engine().hold_steps());
    let change = w.update(|_, cx| {
        cx.subscribe(&chat, move |chat, _: &Changed, cx| {
            chat.update(cx, |c, _| {
                if c.thread.preparing().is_some() {
                    c.thread
                        .desk_with(|t| t.record_mut().permissions = Permissions::Bypass);
                    steps.close();
                }
            });
        })
    });
    click(w, "send");
    wait(&chat, w, |c| !c.thread.busy());
    drop(change);
    chat.read_with(w, |c, cx| {
        assert!(c.thread.agent().is_none() && c.turns().is_empty());
        assert!(c.thread.error().unwrap().contains("permissions"));
        assert_eq!(c.draft_value(cx).as_ref(), "careful");
    });
}

#[gpui::test]
fn a_thread_with_messages_starts_on_manual(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let mut record = Record::new(tmp.path().into());
    record
        .session
        .import_exchange("before".into(), "reply".into());
    // Threads saved before this setting existed asked about everything.
    let mut saved = serde_json::to_value(&record).unwrap();
    assert!(
        saved
            .as_object_mut()
            .unwrap()
            .remove("permissions")
            .is_some()
    );
    let record: Record = serde_json::from_value(saved).unwrap();
    let (chat, w) = open(cx, record, &worker);
    assert_eq!(permissions(&chat, w), Permissions::Manual);
    assert!(w.debug_bounds("choose-permissions").is_some());
}

/// Nobody typed these words here: they are a picture, or came back with a key.
#[gpui::test]
fn what_was_sent_without_typing_leaves_the_composer(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    let mut worker = Worker::start(tmp.path().join("support"));
    let left = |chat: &Entity<Chat>, w: &VisualTestContext| {
        chat.read_with(w, |chat, cx| chat.draft_message(cx))
    };
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    w.write_to_clipboard(super::pictures::copied());
    w.simulate_keystrokes("secondary-v");
    w.run_until_parked();
    assert_eq!(left(&chat, w).pictures.len(), 1);
    click(w, "send");
    wait(&chat, w, begun);
    assert_eq!(left(&chat, w), Message::default());
    fs::write(&release, "").unwrap();
    wait(&chat, w, |c| !c.thread.busy());
    assert_eq!(left(&chat, w), Message::default());
    w.simulate_input("some words");
    fs::remove_file(&release).unwrap();
    click(w, "send");
    wait(&chat, w, begun);
    fs::write(&release, "").unwrap();
    wait(&chat, w, |c| !c.thread.busy());
    chat.update(w, |c, _| c.shutdown());
    worker.finish();

    // The same in a chat that was opened again, with Up and Enter.
    fs::remove_file(&release).unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let listing = worker.archive.load(tmp.path().into(), None);
    let record = listing.recv_blocking().unwrap().unwrap().records.remove(0);
    let (chat, w) = open(cx, record, &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    wait(&chat, w, |c| c.thread.opened_here());
    w.simulate_keystrokes("up");
    assert_eq!(left(&chat, w).text, "some words");
    w.simulate_keystrokes("enter");
    wait(&chat, w, begun);
    assert_eq!(left(&chat, w), Message::default());
    fs::write(&release, "").unwrap();
    wait(&chat, w, |c| !c.thread.busy());
    assert_eq!(left(&chat, w), Message::default());
    chat.update(w, |c, _| c.shutdown());
}
