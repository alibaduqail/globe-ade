//! Properties that hold across every recording, and how the wire layer copes
//! with lines the recordings do not contain.

mod common;

use common::{Line, recording, recording_names, records, replay, transcript};
use globe_core::claude::{self, Decoder};
use globe_core::session::{
    Command, Decision, Diagnostics, Event, ItemContent, Session, ToolCall, ToolCallId, ToolInput,
};
use serde_json::{Value, json};

#[test]
fn a_block_that_streamed_differently_keeps_its_completed_content() {
    for (name, delta, field, blocks) in [
        ("text", "text_delta", "text", 1),
        ("tool", "input_json_delta", "partial_json", 2),
    ] {
        let garbled = records(name).into_iter().map(|mut r| {
            if r.msg["event"]["delta"]["type"] == delta {
                r.msg["event"]["delta"][field] = json!("garbled");
            }
            Line::from(r)
        });
        let garbled = replay(garbled);
        assert_eq!(
            garbled.session.diagnostics(),
            Diagnostics {
                discrepancies: blocks,
                ..Diagnostics::default()
            },
            "{name}"
        );
        let clean = replay(recording(name));
        assert_eq!(
            transcript(&garbled.session),
            transcript(&clean.session),
            "{name}"
        );
    }
}

#[test]
fn answering_a_withdrawn_request_changes_nothing_but_is_counted() {
    let replay = replay(recording("permission-interrupt"));
    let withdrawn = replay
        .steps
        .iter()
        .find_map(|s| match &s.event {
            Event::RequestWithdrawn { request } => Some(request.clone()),
            _ => None,
        })
        .expect("the CLI withdrew a request");
    let mut session = replay.session;
    let before = transcript(&session);
    assert!(session.request(&withdrawn).is_none());

    session.apply(Event::Sent(Command::Answer {
        request: withdrawn,
        decision: Decision::Deny {
            message: "late".to_owned(),
        },
    }));

    assert!(session.requests().is_empty());
    assert_eq!(transcript(&session), before);
    assert_eq!(
        session.diagnostics(),
        Diagnostics {
            unmatched: 1,
            ..Diagnostics::default()
        }
    );
}

#[test]
fn every_recording_replays_with_nothing_unexplained() {
    let names = recording_names();
    assert_eq!(names.len(), 33, "the README lists 33 recorded sessions");
    for name in &names {
        let replay = replay(recording(name));
        assert!(!replay.steps.is_empty(), "{name}");
        assert_eq!(replay.parse_errors, 0, "{name}");
        assert_eq!(
            replay.session.diagnostics(),
            Diagnostics::default(),
            "{name}"
        );
        assert!(
            replay.steps.windows(2).all(|w| w[0].seq < w[1].seq),
            "{name}: Seq must strictly increase"
        );
    }
}

#[test]
fn auto_and_bypass_write_a_file_without_asking() {
    for (name, mode) in [
        ("permission-auto", "auto"),
        ("permission-bypass", "bypassPermissions"),
    ] {
        let modes: Vec<_> = recording(name)
            .into_iter()
            .filter_map(|line| match line {
                Line::Out(text) => serde_json::from_str::<Value>(&text).ok(),
                _ => None,
            })
            .filter_map(|line| Some(line["permissionMode"].as_str()?.to_owned()))
            .collect();
        assert_eq!(modes, [mode]);
        let events = replay(recording(name)).steps;
        let has = |wanted: fn(&Event) -> bool| events.iter().any(|step| wanted(&step.event));
        assert!(!has(|event| matches!(event, Event::RequestOpened { .. })));
        assert!(has(|event| matches!(
            event,
            Event::ToolFinished {
                is_error: false,
                ..
            }
        )));
    }
}

#[test]
fn a_tool_call_names_its_files_once_its_input_is_complete() {
    let calls = |session: &Session| {
        let items = session.turns().iter().flat_map(|turn| &turn.items);
        let calls = items.filter_map(|item| match &item.content {
            ItemContent::ToolCall(call) => Some(call.clone()),
            _ => None,
        });
        calls.collect::<Vec<_>>()
    };
    for (name, file) in [("tool", "notes.txt"), ("permission-deny", "hello.txt")] {
        let replay = replay(recording(name));
        let mut partial = replay.steps.iter().flat_map(|step| calls(&step.after));
        assert!(
            partial.any(
                |call| matches!(&call.input, ToolInput::Partial(text) if text.contains("file_path"))
                    && call.files().is_empty()
            ),
            "{name}"
        );
        let calls = calls(&replay.session);
        let files: Vec<_> = calls.iter().flat_map(ToolCall::files).collect();
        assert_eq!(files, [format!("/private/tmp/globe-fixture/{name}/{file}")]);
    }
}

#[test]
fn a_tool_call_without_files_names_none() {
    let call = |input| {
        ToolCall::new(
            ToolCallId::new("t"),
            "Tool".into(),
            ToolInput::Complete(input),
        )
    };
    for input in [
        json!({ "command": "ls" }),
        json!({ "file_path": 3, "changes": "none" }),
        json!(null),
    ] {
        assert!(call(input).files().is_empty());
    }
    let notebook = json!({ "notebook_path": "/a/b.ipynb", "new_source": "" });
    assert_eq!(call(notebook).files(), ["/a/b.ipynb"]);
}

#[test]
fn encoding_reproduces_every_recorded_stdin_line() {
    let (mut prompts, mut allows, mut denies, mut interrupts) = (0, 0, 0, 0);
    let mut for_session = 0;
    for name in recording_names() {
        let host = |r: &common::Record| r.dir == "in" && !common::by_itself(&r.msg.to_string());
        for record in records(&name).into_iter().filter(host) {
            let sent = claude::parse_host_line(&record.msg.to_string())
                .unwrap_or_else(|| panic!("{name}: not a command: {}", record.msg));
            match &sent.command {
                Command::Prompt(_) => prompts += 1,
                Command::Answer {
                    decision: Decision::Allow { .. },
                    ..
                } => allows += 1,
                Command::Answer {
                    decision: Decision::AllowForSession { .. },
                    ..
                } => for_session += 1,
                Command::Answer {
                    decision: Decision::Deny { .. },
                    ..
                } => denies += 1,
                Command::Interrupt => interrupts += 1,
            }
            let id = sent.interrupt_id.as_deref().unwrap_or_default();
            let encoded: Value =
                serde_json::from_str(&claude::encode(&sent.command, sent.pictures, id))
                    .expect("encode writes JSON");
            assert_eq!(encoded, record.msg, "{name}");
        }
    }
    assert!(
        prompts > 0 && allows > 0 && for_session > 0 && denies > 0 && interrupts > 0,
        "every kind of command was checked"
    );
}

#[test]
fn a_line_that_is_not_json_is_an_error_and_later_lines_still_decode() {
    assert!(claude::parse("not json").is_err());
    assert!(claude::parse(r#"{"type": "system""#).is_err());

    let clean = replay(recording("text"));
    let mut lines = recording("text");
    lines.insert(6, Line::Out("not json {".to_owned()));
    let dirty = replay(lines);

    assert_eq!(dirty.parse_errors, 1);
    assert_eq!(dirty.session.diagnostics(), Diagnostics::default());
    assert_eq!(transcript(&dirty.session), transcript(&clean.session));
}

#[test]
fn a_tool_result_made_of_parts_still_reaches_its_tool_call() {
    let line = r#"{"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "two files"}, {"type": "image", "source": {}}]}]}}"#;
    let events = Decoder::new().decode(claude::parse(line).expect("the line is JSON"));
    match events.as_slice() {
        [
            Event::ToolFinished {
                output, is_error, ..
            },
        ] => {
            assert_eq!(output, "two files\n[image]");
            assert!(!is_error);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_json_line_of_an_unknown_type_decodes_to_unrecognized_and_nothing_else() {
    let lines = [
        (r#"{"type": "brand_new", "x": 1}"#, "brand_new"),
        (
            r#"{"type": "system", "subtype": "compact_boundary"}"#,
            "compact_boundary",
        ),
        (
            r#"{"type": "stream_event", "api_message_id": "m", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "citations_delta"}}}"#,
            "citations_delta",
        ),
        (r#"[1, 2]"#, "untyped"),
    ];
    for (line, name) in lines {
        let events = Decoder::new().decode(claude::parse(line).expect("the line is JSON"));
        match events.as_slice() {
            [Event::Unrecognized { kind }] => assert!(kind.contains(name), "{kind}"),
            other => panic!("{line}: {other:?}"),
        }
        let mut session = Session::new();
        for event in events {
            session.apply(event);
        }
        assert_eq!(
            session.diagnostics(),
            Diagnostics {
                unrecognized: 1,
                ..Diagnostics::default()
            }
        );
        assert!(session.turns().is_empty());
    }
}

#[test]
fn snapshots_alone_give_the_same_transcript_as_the_full_stream() {
    // kill-mid-turn's block is cut off before its snapshot is written.
    for name in recording_names()
        .into_iter()
        .filter(|n| n != "kill-mid-turn")
    {
        let full = replay(recording(&name));
        let snapshots_only = replay(
            records(&name)
                .into_iter()
                .filter(|r| !(r.dir == "out" && r.msg["type"] == "stream_event"))
                .map(Line::from),
        );
        assert_eq!(
            snapshots_only.session.diagnostics(),
            Diagnostics::default(),
            "{name}"
        );
        assert_eq!(
            transcript(&snapshots_only.session),
            transcript(&full.session),
            "{name}"
        );
    }
}

#[test]
fn listing_models_sends_no_prompt_and_reads_versions_and_what_is_configured() {
    let mut answers = String::new();
    let mut asked = Vec::new();
    for record in records("models") {
        match record.dir.as_str() {
            "out" => answers += &format!("{}\n", record.msg),
            "in" => asked.push(record.msg),
            _ => {}
        }
    }
    let mut sent = Vec::new();
    let mut answers = answers.as_bytes();
    let list = claude::list_models(&mut sent, &mut answers).unwrap();
    let effort = claude::model_effort(&mut sent, &mut answers, "opus").unwrap();
    assert_eq!(effort.as_deref(), Some("medium"));
    let sent: Vec<Value> = serde_json::Deserializer::from_slice(&sent)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(sent, asked);

    assert_eq!(list.configured.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(list.configured_effort.as_deref(), Some("medium"));
    assert!(list.models.iter().all(|m| m.value != "default"));
    let opus = &list.models[0];
    assert_eq!(
        (&*opus.value, &*opus.name, &*opus.resolved, opus.older),
        ("opus", "Opus 5.6", "claude-opus-5-6", false)
    );
    assert!(opus.efforts.iter().any(|e| e == "max"));
    let old = list.models.iter().find(|m| m.name == "Opus 4.6").unwrap();
    assert!(old.older && old.value == "claude-opus-4-6");
}

#[test]
fn listing_models_survives_unknown_shapes_and_reports_a_missing_answer() {
    let answer = |id: &str, body: Value| {
        let response = json!({"subtype":"success","request_id":id,"response":body});
        format!(
            "{}\n",
            json!({"type":"control_response","response":response})
        )
    };
    let models =
        json!({"models":[{"value":"default","resolvedModel":"m-2"},{"value":7},{"value":"m"}]});
    let noise = "{\"type\":\"system\",\"subtype\":\"new\"}\n";
    let refused = json!({"type":"control_response","response":{"subtype":"error","request_id":"settings","error":"unknown"}});
    let lines = format!("{noise}{}{refused}\n", answer("models", models));
    let list = claude::list_models(Vec::new(), lines.as_bytes()).unwrap();
    assert_eq!(list.models.len(), 1);
    assert_eq!(list.models[0].name, "m");
    assert_eq!(list.configured.as_deref(), Some("m-2"));

    assert!(claude::list_models(Vec::new(), noise.as_bytes()).is_err());
    let none = answer("models", json!({"models":[]})) + &answer("settings", json!({}));
    assert!(claude::list_models(Vec::new(), none.as_bytes()).is_err());

    let refused = json!({"type":"control_response","response":{"subtype":"error","request_id":"model","error":"unknown"}});
    let mut sent = Vec::new();
    let effort = claude::model_effort(&mut sent, format!("{noise}{refused}\n").as_bytes(), "gone");
    // A refused model must not be credited with the effort of the one before it.
    assert_eq!(effort.unwrap(), None);
    assert_eq!(String::from_utf8(sent).unwrap().lines().count(), 1);
}

#[test]
fn a_model_named_without_its_version_gets_it_from_the_description() {
    let named = |name: &str, description: &str| {
        let models = serde_json::json!({"type": "control_response", "response": {
            "request_id": "models",
            "response": {"models": [
                {"value": "opus", "displayName": name, "description": description},
            ]},
        }});
        let settings = serde_json::json!({"type": "control_response", "response": {
            "request_id": "settings",
            "response": {"applied": {"model": null}},
        }});
        let answers = format!("{models}\n{settings}\n");
        let list = claude::list_models(Vec::new(), answers.as_bytes()).unwrap();
        list.models[0].name.clone()
    };
    assert_eq!(named("Opus", "Opus 5.6 · For complex work"), "Opus 5.6");
    assert_eq!(named("Opus 5.6", "For complex work"), "Opus 5.6");
    assert_eq!(named("Opus", "Opus for 2 kinds of work"), "Opus");
    assert_eq!(named("Opus", "For complex work"), "Opus");
}

#[test]
fn a_call_that_was_kept_from_running_is_told_from_one_that_ran() {
    for (name, declined, refused) in [
        ("permission-allow", false, false),
        ("permission-deny", true, true),
        // The user pressed Stop in place of an answer.
        ("permission-interrupt", false, true),
        // The user pressed Stop while it ran.
        ("interrupt-tool", false, false),
    ] {
        let replay = replay(recording(name));
        let items = replay.session.turns().iter().flat_map(|turn| &turn.items);
        let marked: Vec<_> = items
            .filter_map(|item| match &item.content {
                ItemContent::ToolCall(call) => Some((call.declined, call.refused())),
                _ => None,
            })
            .collect();
        assert_eq!(marked, [(declined, refused)], "{name}");
    }
}
