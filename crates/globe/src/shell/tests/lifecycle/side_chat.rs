use super::*;
use crate::shell::tests::safety::wait_for;
use globe_core::session::BlockContent;

fn conversation(saved: &Saved, title: &str) -> Record {
    let mut record = saved.record(title, DAY);
    record.sources.insert(0, Default::default());
    record
}

fn allow_side_chats(w: &mut VisualTestContext) {
    wait_for(w, "handoff-toggle");
    click(w, "handoff-toggle");
    w.run_until_parked();
}

fn reply(child: &Entity<Chat>, w: &mut VisualTestContext, prompt: &str, answer: &str) {
    w.update(|window, cx| {
        child.update(cx, |chat, cx| {
            chat.feed(
                vec![
                    Event::Sent(Command::Prompt(prompt.into())),
                    Event::BlockCompleted {
                        block: serde_json::from_value(1.into()).unwrap(),
                        content: BlockContent::Text(answer.into()),
                        aborted: false,
                    },
                    Event::TurnFinished {
                        outcome: Outcome::Completed,
                    },
                ],
                window,
                cx,
            );
        });
    });
}

#[gpui::test]
fn a_regular_fork_of_a_side_chat_links_to_the_original_context(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    saved
        .history()
        .save(&conversation(&saved, "Main task"))
        .unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "live-prompt");
    let parent = selected(&shell, w);
    allow_side_chats(w);
    click(w, "new-side-chat");
    wait_for(w, "side-chat-bar");
    let child = selected(&shell, w);
    reply(&child, w, "Why?", "For later.");
    wait_for(w, "side-add");
    w.simulate_input("/fork");
    w.simulate_keystrokes("escape enter");
    wait_for(w, "begun-bar");
    let fork = selected(&shell, w);
    assert_ne!(fork, child);
    assert!(!fork.read_with(w, |chat, _| chat.is_side_chat()));
    assert!(w.debug_bounds("side-close").is_none());
    assert!(w.debug_bounds("side-add").is_none());
    shell.read_with(w, |s, cx| {
        assert_eq!(s.spaces[s.active].rows(cx).count(), 2)
    });
    click(w, "side-parent");
    w.run_until_parked();
    assert_eq!(selected(&shell, w), parent);
}

#[gpui::test]
fn selecting_an_assistant_passage_opens_an_unsent_side_chat_from_the_menu(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let mut record = conversation(&saved, "Review");
    record
        .session
        .import_exchange("What happened?".into(), "The cache was empty.".into());
    record.sources.insert(1, Default::default());
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "live-answer");
    let parent = selected(&shell, w);
    allow_side_chats(w);
    w.simulate_input("Unsent main draft");
    let row = w.debug_bounds("live-answer").unwrap();
    let left = row.bottom_left() + gpui::point(px(39.), px(-12.));
    let right = row.bottom_right() + gpui::point(px(-60.), px(-12.));
    w.simulate_mouse_down(left, MouseButton::Left, Modifiers::default());
    w.simulate_mouse_move(right, MouseButton::Left, Modifiers::default());
    w.run_until_parked();
    w.simulate_mouse_up(right, MouseButton::Left, Modifiers::default());
    w.simulate_keystrokes("secondary-c");
    let passage = w.read_from_clipboard().unwrap().text().unwrap();
    assert!(passage.contains("cache"));
    let at = left + gpui::point(px(32.), px(0.));
    w.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    w.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    w.run_until_parked();
    w.simulate_keystrokes("up enter");
    wait_for(w, "side-chat-bar");
    let child = selected(&shell, w);
    assert_ne!(child, parent);
    child.read_with(w, |chat, cx| {
        assert!(chat.turns().is_empty());
        assert_eq!(chat.typed(cx), format!("> {}\n\n", passage.trim()));
    });
    assert_eq!(
        parent.read_with(w, |chat, cx| chat.typed(cx)),
        "Unsent main draft"
    );
}

#[gpui::test]
fn side_chat_can_open_beside_the_parent_or_move_to_the_main_view(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    saved
        .history()
        .save(&conversation(&saved, "Main task"))
        .unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "live-prompt");
    let parent = selected(&shell, w);
    allow_side_chats(w);
    let panes =
        |w: &VisualTestContext| shell.read_with(w, |s, cx| s.spaces[s.active].panes(cx).len());
    w.simulate_keystrokes(COMMANDS);
    w.simulate_input("New side chat");
    w.simulate_keystrokes("enter");
    wait_for(w, "side-chat-bar");
    let child = selected(&shell, w);
    w.simulate_input("Pending question");
    assert_eq!(panes(w), 2);
    click(w, "side-main");
    w.run_until_parked();
    assert_eq!(selected(&shell, w), child);
    assert_eq!(panes(w), 1);
    let secondary = w.update(|_, cx| Modifiers::secondary_key(cx));
    for (button, modifiers, expected) in [
        (MouseButton::Middle, Modifiers::default(), 1),
        (MouseButton::Left, secondary, 1),
        (MouseButton::Left, Modifiers::default(), 2),
    ] {
        click(w, "side-parent");
        wait_for(w, "side-chat-row-0");
        assert_eq!(selected(&shell, w), parent);
        let point = w.debug_bounds("side-chat-row-0").unwrap().center();
        w.simulate_mouse_down(point, button, modifiers);
        w.simulate_mouse_up(point, button, modifiers);
        w.run_until_parked();
        assert_eq!(selected(&shell, w), child);
        assert_eq!(panes(w), expected);
        assert_eq!(
            child.read_with(w, |chat, cx| chat.typed(cx)),
            "Pending question"
        );
    }
}

#[gpui::test]
fn side_chat_returns_results_to_the_detached_parents_own_composer(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    saved
        .history()
        .save(&conversation(&saved, "Parent"))
        .unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "live-prompt");
    let parent = selected(&shell, w);
    allow_side_chats(w);
    w.simulate_input("Keep it");
    shell.update(w, |s, _| s.popouts.enabled = true);
    w.dispatch_action(crate::shell::PopOutThread);
    w.run_until_parked();
    let main = w.update(|window, _| window.window_handle());
    let other = w.cx.windows().into_iter().find(|h| *h != main).unwrap();
    let mut popout = VisualTestContext::from_window(other, &w.cx);
    parent.update(&mut popout, |chat, cx| chat.ask_in_side_chat("Passage", cx));
    wait_for(w, "side-chat-bar");
    let child = selected(&shell, w);
    assert_ne!(child, parent);
    assert_eq!(
        child.read_with(w, |chat, cx| chat.typed(cx)),
        "> Passage\n\n"
    );
    reply(&child, w, "Why?", "Answer from the child");
    wait_for(w, "side-add");
    click(w, "side-add");
    popout.run_until_parked();
    parent.read_with(&popout, |chat, cx| {
        assert_eq!(chat.typed(cx), "Keep it\n\n> Answer from the child\n");
        assert_eq!(chat.turns().len(), 1);
    });
    assert_eq!(popout.cx.windows().len(), 2);
    popout.update(|window, _| window.remove_window());
    w.run_until_parked();
}

#[gpui::test]
fn side_chat_view_preference_survives_relaunch_and_discard_drops_only_an_unused_child(
    cx: &mut TestAppContext,
) {
    use crate::chat::side_chat::OpenTarget;
    cx.executor().allow_parking();
    let saved = Saved::new();
    let record = conversation(&saved, "Main task");
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    w.simulate_resize(size(px(1600.), px(1160.)));
    saved.open(&shell, w);
    wait_for(w, "live-prompt");
    let file = saved.storage.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    w.simulate_keystrokes("secondary-,");
    click(w, "chat-settings");
    click(w, "side-target-main");
    shell.read_with(w, |s, _| s.saver.finish());
    assert_eq!(
        Settings::load(&file)
            .unwrap()
            .activity
            .side_thread_open_target,
        OpenTarget::Main
    );
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    let parent = selected(&shell, w);
    allow_side_chats(w);
    click(w, "new-side-chat");
    wait_for(w, "side-chat-bar");
    assert_ne!(selected(&shell, w), parent);
    shell.read_with(w, |s, cx| assert_eq!(s.spaces[s.active].panes(cx).len(), 1));
    click(w, "side-close");
    crate::chat::tests::wait_for(w, "unused child removed", |w| thread_count(&shell, w) == 1);
    assert_eq!(selected(&shell, w), parent);
    saved.sync(&shell, w);
    assert_eq!(saved.history().load(&saved.root()).unwrap().len(), 1);
}

#[gpui::test]
fn a_side_chat_can_be_mentioned_after_reopening_the_parent(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let record = conversation(&saved, "Main task");
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "live-prompt");
    let parent = selected(&shell, w);
    allow_side_chats(w);
    parent.update(w, |chat, cx| chat.new_side_chat(cx));
    wait_for(w, "side-chat-bar");
    let child = selected(&shell, w);
    reply(&child, w, "Where?", "The cache is local.");
    child.update(w, |chat, cx| chat.checkpoint(cx));
    let handle = shell.read_with(w, |shell, cx| {
        shell.engine.thread(child.read(cx).id()).unwrap()
    });
    handle
        .desk(globe_engine::thread::Action::Rename(
            "Cache architecture".into(),
        ))
        .unwrap();
    handle.drain_saves();
    click(w, "side-parent");
    w.run_until_parked();
    assert_eq!(selected(&shell, w), parent);
    saved.reopen(&shell, w);
    wait_for(w, "live-prompt");
    let parent = selected(&shell, w);
    assert!(parent.read_with(w, |chat, _| chat.can_start_side_chat()));
    assert_eq!(
        parent.read_with(w, |chat, _| chat.id().to_owned()),
        record.id
    );
    w.simulate_input("Compare @architecture");
    wait_for(w, "mention-0");
    w.simulate_keystrokes("enter");
    crate::chat::tests::wait_for(w, "side chat quote", |w| {
        parent.read_with(w, |chat, cx| chat.typed(cx).contains("The cache is local."))
    });
    parent.read_with(w, |chat, cx| {
        let draft = chat.typed(cx);
        assert!(draft.starts_with("Compare "));
        assert!(draft.contains("Cache architecture"));
        assert!(!draft.contains("@architecture"));
        assert_eq!(chat.turns().len(), 1);
        assert!(!chat.summary().at_work);
    });
}

#[gpui::test]
fn side_chat_commands_keep_the_draft_private_after_sharing_is_revoked(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    saved
        .history()
        .save(&conversation(&saved, "Parent"))
        .unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "side-chat-consent");
    let parent = selected(&shell, w);
    assert!(w.debug_bounds("new-side-chat").is_none());
    allow_side_chats(w);
    wait_for(w, "new-side-chat");
    assert!(w.debug_bounds("side-chat-consent").is_none());
    click(w, "handoff-toggle");
    wait_for(w, "side-chat-consent");
    assert!(w.debug_bounds("new-side-chat").is_none());
    w.simulate_input("/side Private question");
    w.simulate_keystrokes("enter");
    wait_for(w, "thread-error");
    assert_eq!(thread_count(&shell, w), 1);
    assert_eq!(selected(&shell, w), parent);
    parent.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), "/side Private question");
        assert_eq!(chat.turns().len(), 1);
        assert!(!chat.summary().at_work);
    });
}

#[gpui::test]
fn changing_providers_leaves_the_side_question_unsent_for_review(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    saved
        .history()
        .save(&conversation(&saved, "Parent"))
        .unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "live-prompt");
    let parent = selected(&shell, w);
    allow_side_chats(w);
    let program =
        crate::chat::tests::worktrees::codex(saved.storage.path(), &saved.root(), "local-model");
    shell.read_with(w, |s, _| s.engine.use_program(program));
    click(w, "choose-model");
    w.simulate_input("local-model");
    click(w, "model-typed-codex");
    w.simulate_keystrokes("escape");
    w.simulate_input("/side Explain this");
    w.simulate_keystrokes("enter");
    wait_for(w, "side-chat-bar");
    let child = selected(&shell, w);
    assert_ne!(child, parent);
    assert!(w.debug_bounds("side-chat-destination").is_some());
    child.read_with(w, |chat, cx| {
        assert_eq!(chat.model(cx).provider, crate::accounts::Provider::Codex);
        assert_eq!(chat.typed(cx), "Explain this");
        assert!(chat.turns().is_empty());
        assert!(!chat.summary().at_work);
    });
    assert_eq!(parent.read_with(w, |chat, cx| chat.typed(cx)), "");
    assert!(!saved.root().join("codex-input").exists());
}

#[gpui::test]
fn both_side_chat_commands_send_to_a_fresh_child_even_while_the_parent_works(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let record = conversation(&saved, "Main task");
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "live-prompt");
    let parent = selected(&shell, w);
    allow_side_chats(w);
    let program = crate::chat::tests::worktrees::agent(saved.storage.path());
    shell.read_with(w, |s, _| s.engine.use_program(program.clone()));
    w.update(|window, cx| parent.update(cx, |chat, cx| chat.receive_partial_reply(window, cx)));
    for (command, question) in [("/side", "Why today?"), ("/btw", "Who asked?")] {
        w.simulate_input(&format!("{command} {question}"));
        w.simulate_keystrokes("enter");
        wait_for(w, "side-add");
        let child = selected(&shell, w);
        assert_ne!(child, parent);
        child.read_with(w, |chat, _| {
            let turns = chat.turns();
            assert_eq!(turns.len(), 1);
            assert_eq!(turns[0].prompt.as_deref(), Some(question));
        });
        click(w, "side-close");
        w.run_until_parked();
        assert_eq!(selected(&shell, w), parent);
        parent.read_with(w, |chat, cx| {
            assert_eq!(chat.typed(cx), "");
            assert!(chat.summary().at_work);
            assert_eq!(chat.summary().queued, 0);
        });
    }
    assert_eq!(thread_count(&shell, w), 3);
}

#[gpui::test]
fn side_chat_keeps_a_running_parent_and_only_adds_the_reply_on_request(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let saved = Saved::new();
    let record = conversation(&saved, "Main task");
    saved.history().save(&record).unwrap();
    let (shell, w) = window(cx);
    saved.open(&shell, w);
    wait_for(w, "live-prompt");
    let parent = selected(&shell, w);
    allow_side_chats(w);
    w.update(|window, cx| parent.update(cx, |chat, cx| chat.receive_partial_reply(window, cx)));
    w.simulate_input("Leave this draft alone");
    parent.update(w, |chat, cx| chat.ask_in_side_chat("So far", cx));
    wait_for(w, "side-chat-bar");
    let child = selected(&shell, w);
    assert_ne!(parent, child);
    child.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), "> So far\n\n");
        assert!(chat.turns().is_empty());
        assert_eq!(chat.parent_id().as_deref(), Some(record.id.as_str()));
    });
    shell.read_with(w, |shell, cx| {
        let space = &shell.spaces[shell.active];
        assert_eq!(space.panes(cx).len(), 2);
        assert_eq!(space.rows(cx).count(), 1);
    });
    reply(&child, w, "Why?", "Only this reply.");
    wait_for(w, "side-add");
    parent.read_with(w, |chat, cx| {
        assert!(chat.summary().at_work);
        assert_eq!(chat.typed(cx), "Leave this draft alone");
    });
    click(w, "side-add");
    w.run_until_parked();
    assert_eq!(selected(&shell, w), parent);
    parent.read_with(w, |chat, cx| {
        assert!(chat.summary().at_work);
        assert_eq!(
            chat.typed(cx),
            "Leave this draft alone\n\n> Only this reply.\n"
        );
        assert_eq!(chat.summary().queued, 0);
    });
}
