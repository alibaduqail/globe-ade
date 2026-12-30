use crate::{MessagePhase, projection::Detail};
use serde_json::json;

#[test]
fn public_tool_previews_keep_the_latest_output_and_respect_the_hosts_retention() {
    let mut detail = Detail::new("t".into(), false);
    detail.apply(json!({
        "kind":"snapshot", "snapshotSequence":1,
        "projection":{
            "thread":{"id":"t"}, "messages":[], "runtimeRequests":[],
            "turnItems":[
                {"type":"command_execution","id":"log","threadId":"t","status":"running","input":"build",
                    "output":format!("oldest\n{}\nnewest","🛠".repeat(16384))},
                {"type":"dynamic_tool","id":"search","threadId":"t","status":"completed",
                    "toolName":"Search","input":{"query":"needles"},"outputExpired":true},
                {"type":"command_execution","id":"fail","threadId":"t","status":"completed","input":"check",
                    "exitCode":0,"outputIndicatesFailure":true},
            ]
        }
    })).unwrap();
    let work = &detail.view.activity;
    assert!(work[0].detail.starts_with("build"));
    assert!(work[0].detail.ends_with("newest"));
    assert!(!work[0].detail.contains("oldest"));
    assert!(work[0].detail.len() < 17_000);
    assert!(work[1].detail.contains("needles"));
    assert!(work[1].detail.ends_with("Output expired."));
    assert!(work[2].failed());
}

#[test]
fn public_work_retains_order_and_errors_across_message_and_item_updates() {
    let mut detail = Detail::new("t".into(), false);
    let reply = json!({
        "id":"a", "threadId":"t", "role":"assistant", "text":"Checking", "streaming":false, "runId":"r"
    });
    let item = json!({
        "type":"assistant_message", "messageId":"a", "threadId":"t", "ordinal":3,
        "status":"completed", "phase":"commentary"
    });
    detail.apply(json!({
        "kind":"snapshot", "snapshotSequence":1,
        "projection":{
            "thread":{"id":"t"}, "messages":[reply], "runtimeRequests":[],
            "turnItems":[item,
                {"type":"reasoning","id":"private","threadId":"t","status":"completed","text":"private"},
                {"type":"command_execution","id":"c","threadId":"t","status":"completed","input":"check","runId":"r","ordinal":4,"exitCode":1},
                {"type":"error","id":"e","threadId":"t","status":"completed","failure":{"message":"Couldn't finish"}}
            ]
        }
    })).unwrap();
    let thread = &detail.view;
    assert_eq!(thread.messages[0].run_id.as_deref(), Some("r"));
    assert_eq!(thread.messages[0].item.ordinal, Some(3));
    assert_eq!(thread.messages[0].item.phase, MessagePhase::Interim);
    assert_eq!(thread.activity.len(), 2);
    let command = &thread.activity[0];
    assert_eq!(command.run_id.as_deref(), Some("r"));
    assert_eq!(command.ordinal, Some(4));
    assert!(command.is_tool() && command.failed());
    assert!(command.detail.ends_with("Exit code 1"));
    let error = &thread.activity[1];
    assert!(!error.is_tool() && error.failed());
    assert_eq!(error.detail, "Couldn't finish");
    for (i, (kind, payload)) in [
        ("message.updated", reply.clone()),
        ("turn-item.updated", json!({"phase":"final_answer","messageId":"b","ordinal":5,"type":"assistant_message","threadId":"t","status":"completed"})),
        ("message.updated", json!({"id":"b","threadId":"t","text":"Ready","role":"assistant","streaming":false})),
    ].into_iter().enumerate() {
        detail.apply(json!({"kind":"event","sequence":i + 2,"event":{"threadId":"t","type":kind,"payload":payload}})).unwrap();
    }
    assert_eq!(detail.view.messages[0].item.ordinal, Some(3));
    assert_eq!(detail.view.messages[1].item.phase, MessagePhase::Final);
    let mut updated = item;
    updated["status"] = json!("interrupted");
    detail.apply(json!({"kind":"event","sequence":5,"event":{"threadId":"t","type":"turn-item.updated","payload":updated}})).unwrap();
    assert!(!detail.view.messages[0].complete());
}
