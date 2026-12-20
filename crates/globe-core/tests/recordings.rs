//! Properties that hold across every recording, and how the wire layer copes
//! with lines the recordings do not contain.

mod common;

use common::{Line, recording, recording_names, records, replay, transcript};
use globe_core::claude::{self, Decoder};
use globe_core::session::{Command, Decision, Diagnostics, Event, Session};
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
    assert_eq!(names.len(), 15, "the README lists 15 recordings");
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
fn encoding_reproduces_every_recorded_stdin_line() {
    let (mut prompts, mut allows, mut denies, mut interrupts) = (0, 0, 0, 0);
    for name in recording_names() {
        for record in records(&name).into_iter().filter(|r| r.dir == "in") {
            let sent = claude::parse_host_line(&record.msg.to_string())
                .unwrap_or_else(|| panic!("{name}: not a command: {}", record.msg));
            match &sent.command {
                Command::Prompt(_) => prompts += 1,
                Command::Answer {
                    decision: Decision::Allow { .. },
                    ..
                } => allows += 1,
                Command::Answer {
                    decision: Decision::Deny { .. },
                    ..
                } => denies += 1,
                Command::Interrupt => interrupts += 1,
            }
            let id = sent.interrupt_id.as_deref().unwrap_or_default();
            let encoded: Value = serde_json::from_str(&claude::encode(&sent.command, id))
                .expect("encode writes JSON");
            assert_eq!(encoded, record.msg, "{name}");
        }
    }
    assert!(
        prompts > 0 && allows > 0 && denies > 0 && interrupts > 0,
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
