use serde_json::{Value, json};

pub(super) fn tools() -> Vec<Value> {
    let name = json!({"type":"string","minLength":1,"pattern":"\\S"});
    vec![
        json!({
            "name":"t3_workflow",
            "description":"Use a registered workflow only when requested. Runs, channels and store entries belong to this thread in this project. List newest first by status, tag or subject. Page with limit and pass the last runId as before when more is true. Request status skipped to page skipped runs. Read a run and steps by runId. Filter questions by kind or store by key prefix. Use store_set with key and value or store_delete with key. Start with workflow, optional input and a stable idempotencyKey. Signal with value and either runId and wait or workflow and channel. Answer a question with {choice, reason?}. Reuse signalId only to retry. Withdraw a question by runId and wait. Resume a paused run or cancel by runId. Changes and hooks require the highest permitted access and desktop approval. Hook paths are secret and can start future runs.",
            "inputSchema":{
                "type":"object","additionalProperties":false,"required":["action"],
                "properties":{
                    "action":{"type":"string","enum":[
                        "list","read","questions","store","hooks","start","signal",
                        "resume","cancel","withdraw","store_set","store_delete"
                    ]},
                    "workflow":name,"input":{},"idempotencyKey":name,"runId":name,
                    "status":{"type":"string","enum":["running","waiting","paused","completed","stopped","skipped","cancelled"]},
                    "tag":name,"subject":name,"kind":name,"wait":name,
                    "key":name,"channel":name,"value":{},"signalId":name,
                    "reason":{"type":"string"},"before":name,
                    "limit":{"type":"integer","minimum":1,"maximum":500}
                }
            },
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":true}
        }),
        json!({
            "name":"t3_workflow_stop",
            "description":"Stop a running Claude workflow coordinator in this thread or a supervised thread you started. Use t3_thread_read with view activity to find its subagentId, then pass that and threadId. The rest of the thread keeps running. Use t3_workflow cancel for a durable run.",
            "inputSchema":{
                "type":"object","additionalProperties":false,"required":["threadId","subagentId"],
                "properties":{"threadId":name,"subagentId":name,"environmentId":{"type":"string","enum":["local"]}}
            },
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::mcp::invocation;

    #[test]
    fn workflow_calls_preserve_json_null_and_route_a_coordinator_stop_separately() {
        let calls = [
            (
                "t3_workflow",
                json!({"action":"start","workflow":"check","idempotencyKey":"r","input":null}),
            ),
            (
                "t3_workflow",
                json!({"action":"signal","workflow":"check","channel":" ci ","value":null}),
            ),
            (
                "t3_workflow",
                json!({"action":"store_set","key":" data ","value":null}),
            ),
            (
                "t3_workflow_stop",
                json!({"threadId":"t","subagentId":"c","environmentId":"local"}),
            ),
        ];
        for (name, args) in calls {
            let call = invocation(name, args.clone()).expect(name);
            let encoded = serde_json::to_value(call).unwrap();
            assert_eq!(encoded["name"], name);
            for (field, value) in args.as_object().unwrap() {
                assert_eq!(encoded["arguments"].get(field), Some(value));
            }
        }
        for args in [
            json!({"action":"start","workflow":"check"}),
            json!({"action":"store_set","key":"x"}),
            json!({"action":"list","projectId":"another"}),
            json!({"action":"read","runId":"  "}),
            json!({"action":"signal","workflow":"check","channel":"ci","signalId":"  ","value":null}),
            json!({"action":"start","workflow":"check","idempotencyKey":"k","runtimeMode":"full-access"}),
        ] {
            assert!(invocation("t3_workflow", args).is_none());
        }
        assert!(invocation("t3_workflow_stop", json!({"threadId":"t"})).is_none());
    }
}
