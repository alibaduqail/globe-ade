use crate::{
    accounts::Provider,
    history::{Fork, Record, Source},
    models::Model,
    thread::Thread,
};
use globe_core::session::{
    Ask, BlockContent, BlockKind, Command, Decision, Event, Outcome, Picture, RequestId, SessionId,
    Task, TaskId, ToolCallId,
};

fn sharing(project: &str) -> Record {
    let mut record = Record::new(project.into());
    record.history_off = false;
    record
}

fn exchange(record: &mut Record, prompt: &str, response: &str) {
    let index = record.session.turns().len();
    record
        .session
        .import_exchange(prompt.into(), response.into());
    record.sources.insert(index, Source::default());
}

fn picture() -> Picture {
    Picture {
        document: None,
        file: "private-picture.png".into(),
        width: 10,
        height: 20,
    }
}

fn document() -> Picture {
    Picture::document(
        &uuid::Uuid::new_v4().to_string(),
        "private-report.csv".into(),
        12,
    )
    .unwrap()
}

#[test]
fn document_references_take_text_room_and_stay_out_of_transfers() {
    let mut record = sharing("/project");
    exchange(&mut record, "A public request", "A public response");
    record.draft_pictures = (0..100).map(|_| document()).collect();
    let history = Thread::new(record, None, Model::default())
        .handoff()
        .unwrap();
    assert!(history.contains("A public request"));
    assert!(!history.contains("private-report"));
}

#[test]
fn a_server_copy_contains_only_reviewable_settled_conversation() {
    let mut record = sharing("/private-project");
    record.draft = "private-draft".into();
    record.title = "private-title".into();
    exchange(
        &mut record,
        "Check the result. Terminal 1 line 3\n```text\nprivate-output\n```\n\nPlease explain.",
        "The test passed.",
    );
    record.sources.get_mut(&0).unwrap().session = Some(SessionId::new("private-session"));
    exchange(
        &mut record,
        "Authorization: Bearer private-credential",
        "-----BEGIN PRIVATE KEY-----\nprivate-key\n-----END PRIVATE KEY-----",
    );
    exchange(&mut record, "Next steps?", "Review task-42 in Asia.");
    exchange(&mut record, "Character direction", "private-\u{202e}hidden");
    exchange(&mut record, "Confirm access", "sk-private-example");
    let mut thread = Thread::new(record, None, Model::default());
    let copy = thread.portable_copy().unwrap();
    let wire = serde_json::to_string(&copy).unwrap();
    for text in [
        "Check the result.",
        "Please explain.",
        "The test passed.",
        "Next steps?",
        "Review task-42 in Asia.",
    ] {
        assert!(wire.contains(text));
    }
    assert!(!wire.contains("private-"));
    assert!(!wire.contains(thread.id()));
    assert_eq!(thread.record().draft, "private-draft");
    assert_eq!(copy.omitted, 3);
    thread.set_history(4, false).unwrap();
    assert!(thread.portable_copy().is_err());
    thread.set_history(4, true).unwrap();
    thread.record.board_agent = Some(crate::board::Agent::Main);
    assert!(thread.portable_copy().is_err());
}

#[test]
fn history_attributes_imports_and_partial_work_without_transferring_private_state() {
    let mut record = sharing("/project");
    exchange(&mut record, "Keep the old interface.", "I added a test.");
    let imported = record.sources.get_mut(&0).unwrap();
    imported.external_author = Some("Imported agent".into());
    let call = ToolCallId::new("private-id");
    let denied = ToolCallId::new("private-refusal");
    let request = RequestId::new("private-request");
    let block = |id: u64| serde_json::from_value(id.into()).unwrap();
    for event in [
        Event::Attached {
            pictures: vec![picture(), document()],
        },
        Event::Sent(Command::Prompt("Run the test.".into())),
        Event::BlockCompleted {
            block: block(1),
            content: BlockContent::Thinking("private-thought".into()),
            aborted: false,
        },
        Event::BlockCompleted {
            block: block(2),
            content: BlockContent::ToolCall {
                name: "Shell".into(),
                call: call.clone(),
                input: serde_json::json!({"command": "private-argument"}),
            },
            aborted: false,
        },
        Event::ToolFinished {
            call,
            output: "private-output".into(),
            is_error: true,
        },
        Event::BlockCompleted {
            block: block(3),
            content: BlockContent::ToolCall {
                name: "Edit".into(),
                call: denied.clone(),
                input: serde_json::json!({"file_path":"private.txt"}),
            },
            aborted: false,
        },
        Event::RequestOpened {
            request: request.clone(),
            call: denied.clone(),
            ask: Ask::Permission {
                tool: "Edit".into(),
                input: serde_json::json!({}),
                description: Some("private-description".into()),
                grants: vec![],
                why: Default::default(),
            },
        },
        Event::Sent(Command::Answer {
            request,
            decision: Decision::Deny {
                message: "private-denial".into(),
            },
        }),
        Event::ToolFinished {
            call: denied,
            output: "private-reason".into(),
            is_error: true,
        },
        Event::BlockStarted {
            block: block(4),
            kind: BlockKind::Text,
        },
        Event::BlockDelta {
            block: block(4),
            text: "The assertion".into(),
        },
        Event::TurnFinished {
            outcome: Outcome::Interrupted,
        },
    ] {
        record.session.apply(event);
    }
    record.sources.insert(
        1,
        Source {
            model: Model {
                provider: Provider::Codex,
                ..Model::default()
            },
            resolved: "test-model".into(),
            session: Some(SessionId::new("private-session")),
            ..Source::default()
        },
    );

    let thread = Thread::new(record, None, Model::default());
    let copy = thread.portable_copy().unwrap();
    assert_eq!(copy.turns.len(), 1);
    assert_eq!(copy.turns[0].user, "Keep the old interface.");
    assert_eq!(copy.turns[0].assistant, "I added a test.");
    assert_eq!(copy.omitted, 1);
    let history = thread.handoff().unwrap();
    let mut rest = history.as_str();
    for part in [
        "Keep the old interface.",
        "Imported agent",
        "I added a test.",
        "interrupted",
        "Run the test.",
        "failed",
        "Command",
        "Codex",
        "test-model",
        "partial",
        "The assertion",
    ] {
        rest = rest
            .split_once(part)
            .unwrap_or_else(|| panic!("{part:?} missing in {history}"))
            .1;
    }
    assert!(history.contains("2 attachments"));
    assert!(!history.contains("private-"));
    assert!(!history.contains("File edit"));
    let page = thread.read_handoff(2, 0).unwrap();
    assert!(page.to_string().contains("The assertion"));
    assert!(!page.to_string().contains("private-"));
    assert!(!page.to_string().contains("File edit"));
    assert!(page["nextTextOffset"].is_null());
    let retry = thread
        .transfer(&Model::default(), &"Run the test.".into(), Some(1))
        .unwrap()
        .history
        .unwrap()
        .to_string();
    assert!(retry.contains("The assertion") && retry.contains("failed"));
    assert!(!retry.contains("Run the test."));
}

#[test]
fn pasted_files_reserve_input_room_and_stay_out_of_other_sessions() {
    let mut record = sharing("/project");
    let prompt = r#"Look at @"/private-data/my project/pasted/pasted-1.txt" and @/private-data/pasted/pasted-2.txt with @src/lib.rs"#;
    exchange(&mut record, prompt, "Done");
    let room = super::room(&record, &Model::default(), None, prompt, &[picture()]).unwrap();
    assert_eq!(
        room.remaining + super::encoded(prompt) + 8_192 + 2 * 4_096 + 32_000,
        128_000
    );
    let thread = Thread::new(record, None, Model::default());
    for text in [
        thread.handoff().unwrap(),
        thread.read_handoff(1, 0).unwrap().to_string(),
    ] {
        assert!(!text.contains("private-data"));
        assert!(text.contains("Look at") && text.contains("@src/lib.rs"));
    }
}

#[test]
fn saved_turn_pages_return_only_finished_transcript_text_on_utf8_boundaries() {
    let mut record = sharing("/project");
    let original = "界🧪".repeat(3000);
    exchange(&mut record, &original, "Did the work.");
    record.draft = "Unsent".into();
    record
        .session
        .apply(Event::Sent(Command::Prompt("Still running".into())));
    let thread = Thread::new(record, None, Model::default());
    assert!(thread.read_handoff(0, 0).is_err());
    assert!(thread.read_handoff(1, 1).is_err());
    assert!(thread.read_handoff(1, usize::MAX).is_err());
    assert!(thread.read_handoff(2, 0).is_err());
    let mut offset = 0;
    let mut restored = String::new();
    for _ in 0..8 {
        let page = thread.read_handoff(1, offset).unwrap();
        assert!(page.to_string().len() < 64_000);
        for item in page["messages"].as_array().unwrap() {
            restored.push_str(item["text"].as_str().unwrap());
        }
        let Some(next) = page["nextTextOffset"].as_u64() else {
            break;
        };
        assert!(next > offset as u64);
        offset = next as usize;
    }
    assert!(offset > 0);
    assert_eq!(restored, format!("{original}Did the work."));
}

#[test]
fn oversized_terminal_output_keeps_the_request_and_attached_review_notes_together() {
    let mut record = sharing("/project");
    exchange(&mut record, "Retain backward compatibility.", "Understood.");
    let user = format!(
        "Inspect this Terminal 2 lines 41-9000\n````text\n{}\n```\nerror code 42\n````\n\n\
         src/lib.rs:19 (turn 1)\n> let old = 1;\nKeep this line public.\n\n\
         Element #save “Save” · x, y, width, height: 1, 2, 3, 4\nhttps://example.invalid/\nFix the label.\n\n\
         Region at (30, 40) · 11 × 12\nAlign it with the toolbar.",
        "界".repeat(31_000)
    );
    exchange(&mut record, &user, "The last test failed.");
    let thread = Thread::new(record, None, Model::default());
    let context = thread.handoff().unwrap();
    for part in [
        "Retain backward",
        "Inspect this Terminal 2",
        "src/lib.rs:19",
        "Keep this line public.",
        "Element #save",
        "Fix the label.",
        "Region at",
        "Align it",
        "error code 42",
        "The last test failed.",
        "t3_thread_read",
        thread.id(),
    ] {
        assert!(context.contains(part), "Missing {part}");
    }
    assert!(context.find("Keep this line public.") < context.find("let old = 1;"));
    assert!(context.find("Align it") < context.find("error code 42"));
    assert!(serde_json::to_vec(&context).unwrap().len() <= 64_000);
}

#[test]
fn a_large_recent_prompt_cannot_displace_the_original_request_or_latest_work() {
    let mut record = sharing("/project");
    exchange(&mut record, "Original constraint", "Accepted");
    let recent = format!("Follow up {} end of request", "x".repeat(3160));
    exchange(&mut record, &recent, "Latest answer");
    let prompt = crate::thread::Message::from("Next");
    let history = super::history(&record, 0..=1, &prompt, None, 4_096)
        .unwrap()
        .to_string();
    for part in [
        "Original constraint",
        "Follow up",
        "end of request",
        "Latest answer",
    ] {
        assert!(history.contains(part), "Missing {part}");
    }
    assert!(serde_json::to_vec(&history).unwrap().len() <= 4_096);
}

#[test]
fn history_keeps_the_first_and_recent_messages_in_order_under_both_limits() {
    let mut record = sharing("/project");
    exchange(&mut record, "Keep UTF-8.", "First reply");
    exchange(&mut record, "Huge", &"🧪界".repeat(20_000));
    exchange(&mut record, "Too many lines", &"line\n".repeat(1_500));
    for _ in 0..200 {
        exchange(&mut record, "Old", &"界🧪\\\"".repeat(100));
    }
    exchange(&mut record, "Newest request", "Latest work");
    record.draft = "界".repeat(20_000);
    record.draft_pictures = vec![picture(), picture()];
    let mut thread = Thread::new(record, None, Model::default());
    let history = thread.handoff().unwrap();
    let draft = &thread.record().draft;
    assert_eq!(draft.len(), 60_000);
    let encoded = serde_json::to_vec(&format!("{history}{draft}")).unwrap();
    assert!(encoded.len() + 2 * 8_192 + 32_000 <= 128_000);
    assert!(history.lines().count() < 1_000);
    assert!(!history.contains("🧪界") && !history.contains("line\n"));
    assert!(!history.contains("Omitted 0"));
    let (_, rest) = history.split_once("Keep UTF-8.").unwrap();
    let (_, rest) = rest.split_once("Newest request").unwrap();
    assert!(rest.contains("Latest work"));
    let huge = "🧪".repeat(30_000);
    thread.keep_draft(huge.clone());
    assert!(thread.handoff().is_none());
    assert_eq!(thread.record().draft, huge);
}

#[test]
fn a_native_fork_only_offers_the_missing_suffix_until_it_starts_fresh() {
    let mut record = sharing("/project");
    exchange(&mut record, "Shared", "Already known");
    exchange(&mut record, "Extra", "Still needed");
    record.fork = Some(Fork {
        known: 1,
        turns: 2,
        session: SessionId::new("parent"),
        from: "first".into(),
    });
    let mut thread = Thread::new(record, None, Model::default());
    let suffix = thread.handoff().unwrap();
    assert!(suffix.contains("Extra") && suffix.contains("Still needed"));
    assert!(!suffix.contains("Shared"));
    thread.lost = true;
    assert!(thread.handoff().is_none());
    thread.start_fresh(1).unwrap();
    let full = thread.handoff().unwrap();
    assert!(full.contains("Shared") && full.contains("Still needed"));
}

#[test]
fn disabling_portable_history_prevents_transfer_and_tool_reads_until_reenabled() {
    let mut record = sharing("/project");
    exchange(&mut record, "Sensitive but visible", "First provider.");
    let mut thread = Thread::new(record, None, Model::default());
    let automatic = |thread: &Thread| {
        thread
            .transfer(thread.choice(), &"Next".into(), None)
            .unwrap()
            .history
    };
    assert!(thread.handoff().is_some());
    assert!(automatic(&thread).is_some());
    thread.set_history(0, false).unwrap();
    assert!(automatic(&thread).is_none());
    assert!(thread.read_handoff(1, 0).is_err());
    assert!(thread.set_history(1, true).is_err());
    assert!(automatic(&thread).is_none());
    thread.set_history(0, true).unwrap();
    assert!(automatic(&thread).is_some());
    assert!(thread.handoff().unwrap().contains("Sensitive but visible"));
}

#[test]
fn a_second_switch_does_not_embed_a_previous_handoff_or_double_the_draft() {
    let mut record = sharing("/project");
    exchange(&mut record, "Original", "Initial answer");
    let mut thread = Thread::new(record, None, Model::default());
    let draft = format!("{}Follow up", thread.handoff().unwrap());
    thread.keep_draft(draft.clone());
    assert!(thread.handoff().is_none());
    thread.keep_draft("/clear");
    assert!(thread.handoff().is_none());
    thread.keep_draft("");
    exchange(&mut thread.record, &draft, "New answer");
    let history = thread.handoff().unwrap();
    assert_eq!(history.matches("Original").count(), 1);
    assert!(history.contains("Follow up") && history.contains("New answer"));
    thread.record.session.apply(Event::Background {
        tasks: vec![Task {
            id: TaskId::new("job"),
            wait: Default::default(),
            workflow: false,
            description: "Work".into(),
            call: None,
        }],
    });
    assert!(thread.handoff().is_none());
}
