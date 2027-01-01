use super::{Pending, Rows, Run, detail, project, shell, time};
use crate::Access;
use globe_core::session::{
    Ask, BlockContent, BlockId, BlockKind, Choice, Command, Event, Grant, ImportedItem, Outcome,
    Picture, Question, Request, RequestId, Task, TaskId, ToolCallId, ToolResult,
};
use globe_engine::{
    engine::{Engine, Space},
    history::{Delivered, Delivery, Record, Source, Visibility},
};
use serde_json::{Value, json};

fn access(operate: bool) -> Access {
    Access {
        operate,
        ..Access::default()
    }
}

fn changes() -> Access {
    Access {
        changes: true,
        ..Access::default()
    }
}

fn project_space() -> Space {
    Space {
        root: "/workspace/project".into(),
        name: "Project".into(),
        model: Default::default(),
        symbol: String::new(),
        colors: (0, 0),
        instructions: None,
    }
}

#[test]
fn board_transcripts_are_local_even_on_a_shared_project() {
    let engine = Engine::new(None);
    let space = project_space();
    for private in [false, true] {
        let mut saved = serde_json::to_value(Record::new(space.root.clone())).unwrap();
        if private {
            saved["board_agent"] = json!({"task": 7});
        }
        let mut record: Record = serde_json::from_value(saved).unwrap();
        record
            .session
            .import_exchange("Private task".into(), "Result".into());
        let handle = engine.adopt(record, space.model.clone());
        assert_eq!(shell(&handle, &space).is_none(), private);
        assert_eq!(detail(&handle, &space, access(true)).is_none(), private);
    }
}

#[test]
fn only_open_project_conversations_are_exposed() {
    let engine = Engine::new(None);
    let space = project_space();
    assert_eq!(project(&space)["id"], space.id());
    let mut record = Record::new(space.root.clone());
    record.draft = "Unsent draft".to_owned();
    let handle = engine.adopt(record, space.model.clone());
    assert!(shell(&handle, &space).is_none());
    assert!(detail(&handle, &space, access(true)).is_none());
    handle.desk_with(|thread| {
        thread
            .record_mut()
            .session
            .import_exchange("Sent".into(), "Reply".into());
    });
    let mut other = project_space();
    other.root = "/workspace/other".into();
    assert!(shell(&handle, &other).is_none());
    assert!(detail(&handle, &other, access(true)).is_none());
    assert!(detail(&handle, &space, access(false)).is_some());
    handle.desk_with(|thread| thread.record_mut().visibility = Visibility::Archived);
    assert!(shell(&handle, &space).is_none());
    assert!(detail(&handle, &space, access(true)).is_none());
    handle.desk_with(|thread| thread.record_mut().visibility = Visibility::Visible);
    assert!(shell(&handle, &space).is_some());
    handle.close();
    assert!(shell(&handle, &space).is_none());
    assert!(detail(&handle, &space, access(true)).is_none());
}

#[test]
fn lists_saved_outlines_without_opening_or_reading_prompts() {
    let space = project_space();
    let mut saved = serde_json::to_value(Record::new(space.root.clone())).unwrap();
    saved["outline"] = json!({"turns":3,"last":{"Finished":"Completed"}});
    saved["draft"] = json!("Private draft");
    let engine = Engine::new(None);
    let handle = engine.adopt(serde_json::from_value(saved).unwrap(), space.model.clone());
    let row = shell(&handle, &space).unwrap();
    assert_eq!(row["status"], "completed");
    assert_eq!(row["itemCount"], 3);
    assert!(!row.to_string().contains("Private"));
    assert!(detail(&handle, &space, access(false)).is_none());
    assert!(!handle.opened_here());
}

fn block(number: u64) -> BlockId {
    serde_json::from_value(json!(number)).unwrap()
}

#[test]
fn only_sent_pictures_with_matching_receipts_appear_on_both_user_rows() {
    let space = project_space();
    let mut record = Record::new(space.root.clone());
    let keep = "65823747-3152-459f-8e77-36bfe91c60a1";
    let removed = "3f7e8238-551c-49b4-a428-f79c4d8bcfef";
    let image = |id: &str, name: &str| json!({"type":"image","id":id,"name":name,"mimeType":"image/png","sizeBytes":128});
    let picture = |file: String| Picture {
        document: None,
        file,
        width: 1,
        height: 1,
    };
    record.session.apply(Event::Attached {
        pictures: vec![
            picture("Private local.png".into()),
            picture(format!("{keep}.png")),
        ],
    });
    record
        .session
        .apply(Event::Sent(Command::Prompt(String::new())));
    record.session.apply(Event::BlockCompleted {
        block: block(1),
        content: BlockContent::Text("Reply".into()),
        aborted: false,
    });
    for (message, turn) in [("sent", Some(0)), ("Private pending", None)] {
        let key = json!({
            "project":space.id(),"command":message,"message":message,"launch":false,
            "fingerprint":vec![0;32],
            "images":[image(removed, "Private removed.png"), image(keep, "view.png")]
        });
        record.deliveries.push(Delivery {
            id: format!("supervised.v1:{key}"),
            asked: Delivered::Queued,
            turn,
            followup: None,
            cancelled: false,
        });
    }
    let handle = Engine::new(None).adopt(record, space.model.clone());
    let projected = detail(&handle, &space, access(false)).unwrap();
    let expected = json!([image(keep, "view.png")]);
    assert_eq!(projected["messages"][0]["id"], "sent");
    assert_eq!(projected["messages"][0]["attachments"], expected);
    assert_eq!(projected["turnItems"][0]["attachments"], expected);
    assert_eq!(
        projected["visibleTurnItems"][0]["item"]["attachments"],
        expected
    );
    assert_eq!(projected["messages"][1]["attachments"], json!([]));
    let serialized = projected.to_string();
    assert!(!serialized.contains("Private"));
    assert!(!serialized.contains(&format!("{keep}.png")));
    assert!(!serialized.contains(removed));
}

#[test]
fn a_live_steer_keeps_its_message_id_and_place_inside_the_run() {
    let space = project_space();
    let mut record = Record::new(space.root.clone());
    record
        .session
        .apply(Event::Sent(Command::Prompt("Go".into())));
    for n in 0..2 {
        record.session.apply(Event::BlockCompleted {
            block: block(n),
            content: BlockContent::Text(format!("Reply {n}")),
            aborted: false,
        });
        record.session.apply(Event::Sent(Command::Steer {
            turn: "never-send-this-provider-id".into(),
            text: format!("Follow {n}"),
        }));
    }
    for (message, followup) in [("first", None), ("another", Some(1))] {
        let key = json!({"project":space.id(),"command":message,"message":message,
            "launch":false,"fingerprint":vec![0;32]});
        let receipt = json!({"id":format!("supervised.v1:{key}"), "turn":0,
            "followup":followup,"asked":"Prompt"});
        record
            .deliveries
            .push(serde_json::from_value(receipt).unwrap());
    }
    let handle = Engine::new(None).adopt(record, space.model.clone());
    let projection = detail(&handle, &space, access(true)).unwrap();
    assert_eq!(projection["runs"][0]["userMessageId"], "first");
    let messages = projection["messages"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|row| row["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Go", "Reply 0", "Follow 0", "Reply 1", "Follow 1"]
    );
    assert_eq!(messages[4]["id"], "another");
    assert!(
        messages
            .iter()
            .all(|row| row["runId"] == projection["runs"][0]["id"])
    );
    assert_eq!(projection["turnItems"][2]["inputIntent"], "steer");
    assert_eq!(projection["turnItems"][4]["inputIntent"], "steer");
    assert!(
        !projection
            .to_string()
            .contains("never-send-this-provider-id")
    );
}

#[test]
fn public_text_keeps_its_identity_when_a_stream_is_corrected() {
    let space = project_space();
    let mut record = Record::new(space.root.clone());
    record.draft = "Private draft".into();
    record.updated_ms = 2_000;
    record.sources.insert(
        0,
        Source {
            at_ms: Some(1_000),
            ..Source::default()
        },
    );
    record.session.import_turn(
        "First".into(),
        [
            ImportedItem::Tool {
                name: "Private tool".into(),
                input: json!({"token":"Private argument"}),
                result: Some(ToolResult {
                    output: "Private output".into(),
                    is_error: false,
                }),
            },
            ImportedItem::Text("First reply".into()),
        ],
        Outcome::Completed,
    );
    record
        .session
        .apply(Event::Sent(Command::Prompt("Next".into())));
    record.session.apply(Event::BlockCompleted {
        block: block(7),
        content: BlockContent::Thinking("Private thought".into()),
        aborted: false,
    });
    record.session.apply(Event::BlockStarted {
        block: block(8),
        kind: BlockKind::Text,
    });
    record.session.apply(Event::BlockDelta {
        block: block(8),
        text: "Draft answer".into(),
    });
    let engine = Engine::new(None);
    let handle = engine.adopt(record, space.model.clone());
    let list = shell(&handle, &space).unwrap();
    assert_eq!(list["status"], "running");
    assert_eq!(list["createdAt"], "1970-01-01T00:00:01.000Z");
    assert!(!list.to_string().contains("Draft answer"));
    let before = detail(&handle, &space, access(false)).unwrap();
    assert_eq!(list["activeRunId"], before["runs"][1]["id"]);
    assert_eq!(before["messages"][3]["streaming"], true);
    assert_eq!(before["messages"][3]["text"], "Draft answer");
    handle.desk_with(|thread| {
        let session = &mut thread.record_mut().session;
        session.apply(Event::BlockCompleted {
            block: block(8),
            content: BlockContent::Text("Corrected".into()),
            aborted: false,
        });
        session.apply(Event::TurnFinished {
            outcome: Outcome::Failed {
                errors: vec!["Private error".into()],
            },
        });
    });
    let after = detail(&handle, &space, access(true)).unwrap();
    let public = detail(&handle, &space, changes()).unwrap();
    let tool = &public["turnItems"][1];
    assert_eq!(tool["type"], "dynamic_tool");
    assert_eq!(tool["status"], "completed");
    assert_eq!(tool["toolName"], "Tool");
    assert!(tool.get("input").unwrap().is_null());
    assert!(tool.get("output").is_none());
    assert_eq!(public["messages"], after["messages"]);
    assert_eq!(public["checkpoints"], json!([]));
    assert_eq!(public["checkpointScopes"], json!([]));
    let list = shell(&handle, &space).unwrap();
    assert_eq!(list["status"], "failed");
    assert!(list["activeRunId"].is_null());
    assert_eq!(after["runs"][1]["status"], "failed");
    assert_eq!(after["messages"][3]["streaming"], false);
    assert_eq!(after["messages"][3]["text"], "Corrected");
    assert_eq!(after["messages"][3]["id"], before["messages"][3]["id"]);
    assert_eq!(after["visibleTurnItems"].as_array().unwrap().len(), 4);
    for (index, entry) in after["visibleTurnItems"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        assert_eq!(entry["position"], index);
        assert_eq!(entry["sourceItemId"], entry["item"]["id"]);
        assert_eq!(entry["item"], after["turnItems"][index]);
        assert_eq!(entry["item"]["messageId"], after["messages"][index]["id"]);
    }
    for row in [list, before, after, public] {
        assert!(!row.to_string().contains("Private"));
    }
}

#[test]
fn changes_only_publishes_recent_tool_labels_and_their_live_status() {
    let space = project_space();
    let mut record = Record::new(space.root.clone());
    let session = &mut record.session;
    session.apply(Event::Sent(Command::Prompt("Run checks".into())));
    let last = super::work::MAX_TOOLS as u64 + 3;
    let called = |number| ToolCallId::new(format!("Private call {number}"));
    for number in 1..=last {
        session.apply(Event::BlockCompleted {
            block: block(number),
            content: BlockContent::ToolCall {
                call: called(number),
                name: if number <= 3 { "Write" } else { "Shell" }.into(),
                input: json!({"command":"Private command"}),
            },
            aborted: false,
        });
        if number < last {
            session.apply(Event::ToolFinished {
                call: called(number),
                output: "Private output".into(),
                is_error: number == last - 1,
            });
        }
    }
    let engine = Engine::new(None);
    let handle = engine.adopt(record, space.model.clone());
    let hidden = detail(&handle, &space, access(true)).unwrap();
    assert_eq!(hidden["turnItems"].as_array().unwrap().len(), 1);
    let live = detail(&handle, &space, changes()).unwrap();
    let rows = live["turnItems"].as_array().unwrap();
    assert_eq!(rows.len(), 1 + super::work::MAX_TOOLS);
    assert!(rows[1..].iter().all(|row| row["toolName"] == "Shell"));
    assert_eq!(rows[rows.len() - 2]["status"], "failed");
    let active = rows.last().unwrap();
    assert_eq!(active["status"], "running");
    assert!(active["completedAt"].is_null());
    assert!(!live.to_string().contains("Private"));
    handle.desk_with(|thread| {
        let session = &mut thread.record_mut().session;
        session.apply(Event::Background {
            tasks: vec![Task {
                id: TaskId::new("Private task"),
                wait: Default::default(),
                workflow: false,
                description: "Private description".into(),
                call: Some(called(last)),
            }],
        });
        session.apply(Event::TurnFinished {
            outcome: Outcome::Completed,
        });
    });
    let background = detail(&handle, &space, changes()).unwrap();
    assert_eq!(background["runs"][0]["status"], "completed");
    assert_eq!(
        background["turnItems"].as_array().unwrap().last().unwrap()["status"],
        "running"
    );
    assert!(!background.to_string().contains("Private"));
    handle.desk_with(|thread| {
        thread
            .record_mut()
            .session
            .apply(Event::Background { tasks: vec![] });
        thread.record_mut().session.apply(Event::ToolFinished {
            call: called(last),
            output: "Private result".into(),
            is_error: false,
        });
    });
    let done = detail(&handle, &space, changes()).unwrap();
    let item = &done["visibleTurnItems"].as_array().unwrap().last().unwrap()["item"];
    assert_eq!(item["id"], active["id"]);
    assert_eq!(item["status"], "completed");
    assert!(!item["completedAt"].is_null());
    assert!(!done.to_string().contains("Private"));
}

fn request_projection(ask: Ask) -> Value {
    let request = Request {
        id: RequestId::new("Private native identifier"),
        opened_at: 5,
        call: ToolCallId::new("Private call"),
        ask,
    };
    let mut rows = Rows::default();
    Pending::read(&request, true).project(
        &Run {
            thread: "t",
            index: 0,
            id: "run".into(),
            revision: None,
            started: time(0),
            updated: time(1),
            prompted: true,
        },
        &mut rows,
    );
    let projected = rows.projection(json!({"id":"t", "updatedAt":time(1)}));
    assert!(!projected.to_string().contains("Private"));
    let live = &projected["runtimeRequests"][0];
    assert_eq!(live["status"], "pending");
    assert_eq!(live["responseCapability"]["type"], "live");
    assert_eq!(
        live["id"],
        projected["visibleTurnItems"][0]["item"]["requestId"]
    );
    assert_eq!(live["nodeId"], projected["nodes"][0]["id"]);
    projected
}

#[test]
fn a_reissued_approval_in_the_same_turn_gets_a_new_identity() {
    let mut request = Request {
        id: RequestId::new("reused"),
        opened_at: 11,
        call: ToolCallId::new("call"),
        ask: Ask::Permission {
            tool: "Shell".into(),
            input: json!({}),
            description: Some("Inspect files".into()),
            grants: vec![],
            why: Default::default(),
        },
    };
    let old = crate::ids::live_request("run", &request);
    request.opened_at += 1;
    assert_ne!(crate::ids::live_request("run", &request), old);
}

#[test]
fn undisclosed_approvals_can_only_be_declined_and_no_grant_is_offered() {
    let permission = |description| Ask::Permission {
        tool: "Shell".into(),
        input: json!({"command":"Private command"}),
        description,
        grants: vec![Grant::Folder("Private path".into())],
        why: Default::default(),
    };
    let simple = request_projection(permission(None));
    let options = &simple["turnItems"][0]["options"];
    assert_eq!(options.as_array().unwrap().len(), 1);
    assert_eq!(options[0]["decision"], "decline");
    let described = request_projection(permission(Some("List files".into())));
    let card = &described["turnItems"][0];
    assert_eq!(card["requestKind"], "command");
    assert!(card["prompt"].as_str().unwrap().contains("List files"));
    assert_eq!(card["options"].as_array().unwrap().len(), 2);
    assert_eq!(card["options"][0]["decision"], "accept");
    assert_eq!(card["options"][1]["decision"], "decline");
}

#[test]
fn choice_cards_need_an_explicit_answer_and_keep_the_provider_label() {
    let projected = request_projection(Ask::Question {
        questions: vec![Question {
            text: "Choose a color".into(),
            header: None,
            multi_select: true,
            allow_custom_answer: false,
            options: vec![Choice {
                label: "Blue".into(),
                description: None,
            }],
        }],
        input: json!({"secret":"Private content"}),
    });
    let item = &projected["turnItems"][0];
    assert_eq!(item["type"], "user_input_request");
    assert_eq!(
        projected["runtimeRequests"][0]["responseCapability"]["supportsFeedback"],
        false
    );
    assert_eq!(item["questions"][0]["id"], "0");
    assert_eq!(item["questions"][0]["multiSelect"], true);
    assert_eq!(item["questions"][0]["required"], true);
    assert_eq!(item["questions"][0]["allowCustomAnswer"], false);
    assert_eq!(item["questions"][0]["options"][0]["value"], "Blue");
}

#[test]
fn waiting_without_a_live_agent_never_offers_actions() {
    let space = project_space();
    let mut record = Record::new(space.root.clone());
    record
        .session
        .apply(Event::Sent(Command::Prompt("Next".into())));
    record.session.apply(Event::BlockStarted {
        block: block(1),
        kind: BlockKind::Text,
    });
    record.session.apply(Event::RequestOpened {
        request: RequestId::new("Private request"),
        call: ToolCallId::new("Private call"),
        ask: Ask::Permission {
            tool: "Shell".into(),
            input: json!({"command":"Private command"}),
            description: Some("Private description".into()),
            grants: vec![],
            why: Default::default(),
        },
    });
    let engine = Engine::new(None);
    let handle = engine.adopt(record, space.model.clone());
    let list = shell(&handle, &space).unwrap();
    assert_eq!(list["status"], "waiting");
    assert!(!list.to_string().contains("Private"));
    for operate in [false, true] {
        let projection = detail(&handle, &space, access(operate)).unwrap();
        assert_eq!(projection["runs"][0]["status"], "waiting");
        assert_eq!(projection["runtimeRequests"], json!([]));
        assert!(!projection.to_string().contains("Private"));
    }
}
