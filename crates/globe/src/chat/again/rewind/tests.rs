use crate::{archive::Worker, chat::tests::open, history::Record};
use globe_core::session::{Command, Event, Outcome};
use gpui::TestAppContext;

#[gpui::test]
fn edit_from_here_preserves_the_prompt_on_cancel_stale_draft_and_success(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(dir.path().join("data"));
    let mut record = Record::new(dir.path().to_owned());
    let id = record.id.clone();
    for text in ["keep", "edit\nthis", "drop"] {
        record
            .session
            .apply(Event::Sent(Command::Prompt(text.into())));
        record.session.apply(Event::TurnFinished {
            outcome: Outcome::Completed,
        });
    }
    let (chat, w) = open(cx, record, &worker);
    w.update(|window, _| window.activate_window());
    w.run_until_parked();
    for case in ["cancel", "stale", "confirm"] {
        w.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                if case == "confirm" {
                    chat.set_draft(Default::default(), window, cx);
                }
                let review = chat.thread.read(|t| t.review_rewind(1)).unwrap();
                chat.edit_from_here(review, window, cx);
            })
        });
        w.run_until_parked();
        assert!(w.has_pending_prompt());
        chat.read_with(w, |chat, cx| {
            assert_eq!(chat.turns().len(), 3);
            assert_eq!(chat.draft_message(cx).text, "edit\nthis");
        });
        if case == "stale" {
            w.update(|window, cx| {
                chat.update(cx, |chat, cx| {
                    chat.set_draft("edit\nthis and more".into(), window, cx)
                })
            });
        }
        w.simulate_prompt_answer(if case == "cancel" {
            "Cancel"
        } else {
            "Revert and keep changes"
        });
        w.run_until_parked();
        chat.read_with(w, |chat, cx| {
            assert_eq!(chat.id(), id);
            assert_eq!(chat.turns().len(), if case == "confirm" { 1 } else { 3 });
            assert_eq!(
                chat.draft_message(cx).text,
                if case == "stale" {
                    "edit\nthis and more"
                } else {
                    "edit\nthis"
                }
            );
        });
    }
    chat.update(w, |chat, _| chat.shutdown());
    worker.finish();
}

#[gpui::test]
fn restoring_files_requires_the_extra_choice_and_rechecks_the_copy(cx: &mut TestAppContext) {
    use crate::chat::tests::worktrees::{git, project};
    use globe_core::git::{Stop, Target, create, keep};
    use globe_engine::history::Source;
    use gpui::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, point, px};
    use std::fs;

    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let project = project(dir.path());
    let data = dir.path().join("data");
    let mut worker = Worker::start(data.clone());
    let mut record = Record::new(project.clone());
    let root = worker.archive.worktree_root(&record);
    let stop = Stop::default();
    let tree = create(&project, &root, "edit", None, &stop).unwrap();
    let target = Target {
        root: root.clone(),
        tree: tree.clone(),
        project: project.clone(),
    };
    record = record.in_worktree(tree);
    let store = data.join("kept");
    let before = keep(&target, &store, &record.id, true, &stop).unwrap();
    let file = root.join("module");
    fs::write(&file, "reply").unwrap();
    git(&root, &["commit", "-qam", "reply"]);
    let after = keep(&target, &store, &record.id, false, &stop).unwrap();
    record
        .session
        .import_exchange("first".into(), "finished".into());
    record.sources.insert(
        0,
        Source {
            kept: Some(before),
            after: Some(after),
            ..Default::default()
        },
    );
    let (chat, w) = open(cx, record, &worker);
    w.update(|window, _| window.activate_window());
    let handle = chat.read_with(w, |chat, _| chat.thread.clone());
    handle.engine().loaded(&project);
    handle.engine().test_owner().loaded(&project);
    for choice in ["Cancel", "change", "restore"] {
        let viewport = w.debug_bounds("live-transcript").unwrap();
        if choice == "restore" {
            // The stale checkout warning can push the prompt above the viewport.
            w.simulate_event(ScrollEvent {
                position: viewport.center(),
                delta: ScrollDelta::Pixels(point(px(0.), viewport.size.height)),
                ..Default::default()
            });
            w.run_until_parked();
        }
        let bubble = w.debug_bounds("live-prompt").unwrap().center();
        assert!(
            viewport.contains(&bubble),
            "{choice}: {bubble:?} outside {viewport:?}"
        );
        w.simulate_mouse_down(bubble, MouseButton::Right, Modifiers::default());
        w.simulate_mouse_up(bubble, MouseButton::Right, Modifiers::default());
        w.run_until_parked();
        w.simulate_keystrokes("down down down down enter");
        w.run_until_parked();
        assert!(w.has_pending_prompt());
        if choice == "change" {
            fs::write(&file, "outside edit").unwrap();
        }
        let window = w.update(|window, _| window.window_handle());
        if choice == "restore" {
            w.deactivate_window();
        }
        w.simulate_prompt_answer(if choice == "Cancel" {
            "Cancel"
        } else {
            "Revert files too"
        });
        if choice == "restore" {
            // AppKit answers the sheet before the parent becomes key again.
            w.spawn(move |mut cx| async move {
                window
                    .update(&mut cx, |_, window, _| window.activate_window())
                    .unwrap();
            })
            .detach();
        }
        w.run_until_parked();
        assert_eq!(w.debug_bounds("thread-error").is_some(), choice == "change");
        assert!(!handle.read(|thread| thread.shares_history()));
        let expected = match choice {
            "change" => "outside edit",
            "restore" => "base",
            _ => "reply",
        };
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
        assert_eq!(
            fs::read_to_string(project.join("module")).unwrap(),
            "user changes"
        );
        assert_eq!(
            handle.read(|t| t.record().turn_count()),
            usize::from(choice != "restore")
        );
        assert_eq!(
            chat.read_with(w, |chat, cx| chat.draft_message(cx).text),
            "first"
        );
        if choice == "change" {
            fs::write(&file, "reply").unwrap();
        }
    }
    chat.update(w, |chat, _| chat.shutdown());
    worker.finish();
}
