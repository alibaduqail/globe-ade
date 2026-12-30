//! Properties that hold across every recording, and how the wire layer copes
//! with lines the recordings do not contain.

mod common;

use common::{Line, recording, recording_names, records, replay, transcript};
use globe_core::claude::{self, Decoder};
use globe_core::readable;
use globe_core::runtime::{Own, Permissions};
use globe_core::session::{
    Ask, BlockContent, Command, Decision, Diagnostics, Event, Grant, ItemContent, Outcome, Session,
    ToolCall, ToolCallId, ToolInput,
};
use serde_json::{Value, json};
use std::path::Path;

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
    assert_eq!(names.len(), 35, "the README lists 35 recorded sessions");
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
        // Paths in the recorded provider messages belong to the recording.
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
                Command::Steer { .. } => panic!("Claude recordings have no native steer command"),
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
fn claude_questions_can_disable_written_answers_individually() {
    let mut line = records("ask-question")
        .into_iter()
        .find(|r| r.msg["type"] == "control_request")
        .expect("recorded question")
        .msg;
    let questions = &mut line["request"]["input"]["questions"];
    let mut fixed = questions[0].clone();
    fixed["question"] = json!("Pick a format");
    fixed["allowCustomAnswer"] = json!(false);
    questions.as_array_mut().unwrap().push(fixed);

    let events = Decoder::new().decode(claude::parse(&line.to_string()).unwrap());
    let [
        Event::RequestOpened {
            ask: Ask::Question { questions, .. },
            ..
        },
    ] = events.as_slice()
    else {
        panic!("expected a single form");
    };
    assert!(questions[0].allow_custom_answer);
    assert!(!questions[1].allow_custom_answer);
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
        (r#"{"type": "system", "subtype": "sung"}"#, "sung"),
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

/// The lines of the CLI that answer what [`claude::plan_limits`] asks.
fn plan_answers() -> String {
    let answers = records("plan-usage").into_iter();
    let answers =
        answers.filter(|line| line.dir == "out" && line.msg["type"] == "control_response");
    answers.map(|line| format!("{}\n", line.msg)).collect()
}

#[test]
fn the_plan_is_read_without_a_prompt() {
    let mut sent = Vec::new();
    let limits = claude::plan_limits(&mut sent, plan_answers().as_bytes())
        .unwrap()
        .unwrap();
    let asked = records("plan-usage").into_iter().filter(|r| r.dir == "in");
    let asked: Vec<Value> = asked.map(|r| r.msg).collect();
    assert_eq!(serde_json::from_slice::<Value>(&sent).unwrap(), asked[1]);

    let new_year = Some(1_893_456_000);
    let told: Vec<_> = limits
        .0
        .iter()
        .map(|l| (&*l.name, l.used, l.resets))
        .collect();
    assert_eq!(
        told,
        [
            ("5-hour limit", 12, new_year),
            ("Weekly limit", 32, new_year),
            ("Weekly limit for Fable", 52, new_year),
        ]
    );
}

#[test]
fn no_plan_is_told_from_no_answer_and_an_unknown_limit_still_counts() {
    let answer = |response: Value| {
        let line = json!({"type":"control_response","response":response});
        claude::plan_limits(Vec::new(), format!("{line}\n").as_bytes()).unwrap()
    };
    let success = |response: Value| {
        answer(json!({"subtype":"success","request_id":"usage","response":response}))
    };
    // As with an API key.
    let none = success(json!({"rate_limits":null,"rate_limits_available":false}));
    assert!(none.unwrap().0.is_empty());
    // It has a plan and couldn't find out, or doesn't know the question.
    assert_eq!(
        success(json!({"rate_limits":null,"rate_limits_available":true})),
        None
    );
    let unknown = json!({"subtype":"error","request_id":"usage","error":"Unsupported"});
    assert_eq!(answer(unknown), None);
    let new = json!({"kind":"monthly","percent":7});
    let limits = success(json!({"rate_limits":{"limits":[new]}})).unwrap();
    assert_eq!((&*limits.0[0].name, limits.0[0].used), ("Another limit", 7));
}

#[test]
fn a_session_knows_how_full_it_is_and_how_much_fits() {
    // The second turn's request holds the first one, and its answer.
    let replay = replay(recording("two-turns"));
    let context = replay.session.context().unwrap();
    assert_eq!(context.model, "claude-haiku-5-5");
    assert_eq!((context.used, context.window), (19_344, Some(1_000_000)));

    // A subagent fills a context of its own.
    let mut decoder = Decoder::new();
    for event in [
        json!({"type":"message_start","message":{"model":"m","usage":{"input_tokens":900}}}),
        json!({"type":"message_delta","usage":{"output_tokens":5}}),
    ] {
        let line = json!({"type":"stream_event","api_message_id":"a","event":event,
            "parent_tool_use_id":"call"});
        assert_eq!(
            decoder.decode(claude::parse(&line.to_string()).unwrap()),
            []
        );
    }
}

#[test]
fn a_size_is_kept_for_its_model_only() {
    let mut session = Session::new();
    let mut fills = |model: &str, used, window| {
        let model = model.to_owned();
        session.apply(Event::ContextUsed {
            model,
            used,
            window,
        });
        session.context().unwrap().percent()
    };
    assert_eq!(fills("small", 50, None), None);
    assert_eq!(fills("small", 50, Some(100)), Some(50));
    assert_eq!(fills("small", 60, None), Some(60));
    assert_eq!(fills("large", 60, None), None);
}

#[test]
fn a_summary_empties_the_context() {
    let mut decoder = Decoder::new();
    let mut decode = |line: Value| decoder.decode(claude::parse(&line.to_string()).unwrap());
    let start =
        json!({"type":"message_start","message":{"model":"m","usage":{"input_tokens":900}}});
    decode(json!({"type":"stream_event","api_message_id":"a","event":start}));
    let boundary =
        json!({"type":"system","subtype":"compact_boundary","compact_metadata":{"post_tokens":40}});
    let filled = Event::ContextUsed {
        model: "m".into(),
        used: 40,
        window: None,
    };
    let [first, Event::BlockCompleted { content, .. }] = &decode(boundary)[..] else {
        panic!("no word about the summary");
    };
    assert_eq!(*first, filled);
    assert!(matches!(content, BlockContent::Text(text) if text.contains("summary")));
    // What the CLI prints about it is for a terminal.
    let printed = json!({"type":"user","message":{"role":"user","content":"Compacted"}});
    assert_eq!(decode(printed), []);
    // The end of the turn must not bring the old size back.
    let result =
        json!({"type":"result","model_usage_since_last_result":{"m":{"contextWindow":100}}});
    assert_eq!(decode(result).len(), 1);
}

/// Counts that make no sense must not cost a turn its end, or a line its meaning.
#[test]
fn a_count_in_an_unknown_shape_only_goes_uncounted() {
    let decode = |line: Value| Decoder::new().decode(claude::parse(&line.to_string()).unwrap());
    let result = json!({"type":"result","is_error":false,"model_usage_since_last_result":[1]});
    let finished = Event::TurnFinished {
        outcome: Outcome::Completed,
    };
    assert_eq!(decode(result), [finished]);
    for line in [
        json!({"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":7}}),
        json!({"type":"rate_limit_event"}),
        json!({"type":"stream_event","api_message_id":"m","event":{"type":"message_start","message":{"usage":-1}}}),
        json!({"type":"stream_event","api_message_id":"m","event":{"type":"message_delta","usage":"none"}}),
    ] {
        assert_eq!(decode(line.clone()), [], "{line}");
    }
}

#[test]
fn the_users_own_commands_are_listed_and_most_of_claudes_are_not() {
    let answer = |id: &str, body: Value| {
        let response = json!({"subtype":"success","request_id":id,"response":body});
        format!(
            "{}\n",
            json!({"type":"control_response","response":response})
        )
    };
    let commands = json!([
        {"name":"compact","description":"Summarize","argumentHint":"[how]","builtin":true},
        {"name":"model","description":"Set the model","builtin":true},
        {"name":"bakery:bake","description":"(bakery) Bake","argumentHint":"<bread>"},
        {"name":"two words"},
        {"name":""},
    ]);
    let model = json!({"value":"opus","resolvedModel":"claude-opus-5-6"});
    let answers = answer("models", json!({"models":[model],"commands":commands}))
        + &answer("settings", json!({}));
    let list = claude::list_models(Vec::new(), answers.as_bytes()).unwrap();
    let names: Vec<_> = list.commands.iter().map(|c| (&*c.name, &*c.hint)).collect();
    assert_eq!(names, [("compact", "[how]"), ("bakery:bake", "<bread>")]);
}

#[test]
fn only_the_highest_choice_starts_programs_of_the_user() {
    let pasted = Path::new("/a b/pasted");
    for (own, safe, hooks, servers) in [
        (Own::Nothing, true, false, false),
        (Own::Skills, false, false, false),
        (Own::All, false, true, true),
    ] {
        let args = claude::args(own, Permissions::Manual, None);
        // Nothing of a project's, whatever the choice.
        assert!(args.windows(2).any(|a| a == ["--setting-sources", "user"]));
        let has = |flag: &str| args.iter().any(|arg| arg == flag);
        assert_eq!(has("--safe-mode"), safe, "{own:?}");
        assert_eq!(!has("--strict-mcp-config"), servers, "{own:?}");
        let off = args.iter().any(|a| a.contains(r#""disableAllHooks":true"#)) || safe;
        assert_eq!(!off, hooks, "{own:?}");
        // While it plans, only Auto leaves what a command may do to a reviewer.
        for permissions in [
            Permissions::Plan,
            Permissions::Manual,
            Permissions::Edits,
            Permissions::Auto,
            Permissions::Bypass,
        ] {
            let args = claude::args(own, permissions, Some(pasted));
            let settings = args.windows(2).filter(|a| a[0] == "--settings");
            let settings: Vec<serde_json::Value> = settings
                .map(|a| serde_json::from_str(&a[1]).unwrap())
                .collect();
            // The CLI takes only the last of several.
            assert!(settings.len() <= 1);
            let asks = settings
                .iter()
                .any(|s| s["useAutoModeDuringPlan"] == json!(false));
            assert_eq!(asks, permissions != Permissions::Auto, "{own:?}");
            // Nor may an agent write what later sessions read. It reads what the user
            // pasted.
            let rules = &settings[0]["permissions"];
            assert_eq!(rules["allow"], json!(["Read(//a b/pasted/**)"]));
            let answer = match (own, permissions) {
                (Own::Nothing, _) => "deny",
                (_, Permissions::Plan | Permissions::Manual | Permissions::Edits) => "ask",
                _ => "",
            };
            for how in ["deny", "ask"] {
                let rule = rules[how][0].as_str().unwrap_or_default();
                assert_eq!(rule.ends_with("/projects/*/memory/**)"), how == answer);
            }
        }
    }
}

/// Such a name could let an agent read more than that folder.
#[test]
fn a_folder_whose_name_is_a_pattern_gets_no_rule() {
    for folder in ["/a*/pasted", "/a)/pasted", "/{a,b}/pasted", "pasted"] {
        let args = claude::args(Own::All, Permissions::Bypass, Some(Path::new(folder)));
        assert!(!args.iter().any(|arg| arg.contains("allow")), "{folder}");
    }
}

/// The turn ends as if nothing were wrong, so this is all the user would see.
#[test]
fn a_hook_that_refuses_a_prompt_says_so_in_the_thread() {
    let mut decoder = Decoder::new();
    let mut told = |outcome: Value| {
        let line = json!({"type":"system","subtype":"informational","level":"warning",
            "content":"UserPromptSubmit operation blocked by hook","prompt_submit_outcome":outcome});
        let events = decoder.decode(claude::parse(&line.to_string()).unwrap());
        events
            .into_iter()
            .map(|event| match event {
                Event::BlockCompleted {
                    content: BlockContent::Text(text),
                    ..
                } => text,
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>()
    };
    let refused = json!({"kind":"blocked_by_hook","prompt_kept":false,"reason":"No bread today"});
    assert_eq!(
        told(refused),
        ["*One of your hooks refused this message:* No bread today"]
    );
    assert!(told(json!({"kind":"sent"})).is_empty());
    assert!(told(Value::Null).is_empty());
}

/// What each request offers for the session, after the CLI said these modes.
fn offers(modes: &[&str], tool: &str) -> Vec<Grant> {
    let mut decoder = Decoder::new();
    let mut decode = |line: Value| decoder.decode(claude::parse(&line.to_string()).expect("JSON"));
    for mode in modes {
        decode(json!({"type":"system","subtype":"status","permissionMode":mode}));
    }
    let suggestions = json!([
        {"type":"addRules","behavior":"allow","rules":[{"toolName":"Bash","ruleContent":"touch:*"}]},
        {"type":"setMode","mode":"acceptEdits"}
    ]);
    let events = decode(json!({"type":"control_request","request_id":"r","request":{
        "subtype":"can_use_tool","tool_name":tool,"tool_use_id":"c","input":{},
        "permission_suggestions":suggestions}}));
    match events.into_iter().next().expect("a request") {
        Event::RequestOpened { ask, .. } => {
            assert_eq!(ask.plan().is_some(), tool == "ExitPlanMode");
            let Ask::Permission { grants, .. } = ask else {
                panic!("a permission");
            };
            grants
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn only_agreeing_to_a_plan_ends_the_planning() {
    let edits = |modes: &[&str], tool| offers(modes, tool).contains(&Grant::Edits);
    // With leave to edit, the CLI would stop planning before there is a plan.
    assert!(edits(&["default"], "Bash"));
    assert!(!edits(&["plan"], "Bash"));
    assert!(!edits(&["default", "plan"], "Bash"));
    assert_eq!(offers(&["plan"], "Bash").len(), 1, "the rule stays");
    assert!(edits(&["plan", "default"], "Bash"));
    // An agent that planned by itself goes back to its mode, and Auto and Bypass
    // allow more than edits.
    assert!(edits(&[], "ExitPlanMode"));
    assert!(edits(&["plan"], "ExitPlanMode"));
    assert!(edits(&["default", "plan", "plan"], "ExitPlanMode"));
    assert!(!edits(&["auto", "plan"], "ExitPlanMode"));
    assert!(!edits(&["bypassPermissions", "plan"], "ExitPlanMode"));
}

#[test]
fn a_plan_can_begin_with_leave_to_edit() {
    let asked = |step: common::Step| match step.event {
        Event::RequestOpened { request, ask, .. } => Some((request, ask)),
        _ => None,
    };
    let mut asked = replay(recording("plan"))
        .steps
        .into_iter()
        .filter_map(asked);
    let (request, ask) = asked.next().unwrap();
    assert_eq!(ask.plan(), Some("# Date the notes\n\n1. Write the date.\n"));
    let Ask::Permission {
        input,
        grants,
        tool,
        ..
    } = &ask
    else {
        panic!("{ask:?}");
    };
    // The file that the CLI keeps it in is no part of what is asked.
    let shown = readable::blocks(input, &[]);
    assert_eq!(shown.len(), 1);
    assert_eq!(
        shown[0].text.trim_end(),
        "# Date the notes\n\n1. Write the date."
    );
    assert_eq!(readable::asks(tool, input, &[]).0, "Start with this plan");
    assert_eq!(readable::summary(input, &[]), "Date the notes");

    let decision = Decision::AllowForSession {
        input: input.clone(),
        grants: grants.clone(),
    };
    let line = claude::encode(&Command::Answer { request, decision }, Vec::new(), "");
    let line: Value = serde_json::from_str(&line).unwrap();
    let mode = json!([{"type":"setMode","mode":"acceptEdits","destination":"session"}]);
    assert_eq!(line["response"]["response"]["updatedPermissions"], mode);
    // The third is about a command, not about a plan.
    assert_eq!(asked.nth(1).unwrap().1.plan(), None);
}
