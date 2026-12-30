use serde_json::{Value, json};

pub(super) fn tools() -> Vec<Value> {
    let mutation = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({"name":name, "description":description, "inputSchema":{
            "type":"object","additionalProperties":false,"properties":properties,"required":required
        },"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":name=="t3_thread_transfer"}})
    };
    let local = json!({"type":"string","enum":["local"]});
    let id = json!({"type":"string","minLength":1});
    let request = json!({"type":"string","minLength":1,"maxLength":256});
    vec![
        mutation(
            "t3_thread_configure",
            "Read provider, model and permission modes. To change an idle thread, pass modelSelection from orchestrator_capabilities. Permission modes stay unchanged. Omit threadId for this thread.",
            json!({"environmentId":local,"threadId":id,
                "modelSelection":{"type":"object","additionalProperties":false,
                    "required":["instanceId","model"],"properties":{"instanceId":id,"model":id,
                    "options":{"type":"object","additionalProperties":false,"properties":{"effort":id}}}}}),
            &[],
        ),
        mutation(
            "t3_thread_transfer",
            "For a linked environmentId use status with threadId, or ask for approval to fork on that server. A separate merge permission enables merge_back into its original parent. Include targetThreadId only for merge_back. Both writes require threadId, an exact run sourcePoint and a short public clientRequestId. Omit title and repository fields. For local transfers from a supervised project-folder conversation, fork this thread or one you launched at the latest completed reply, a run, or a saved checkpoint. Use a runId or checkpointId from t3_thread_read. No turn starts. For a text-only fork in a separate repository in this project, set targetRepositoryPath to its approved absolute folder. Requires local agent access and desktop confirmation. Use a project-folder source and a completed run. A repository fork can return reviewed excerpts to its original idle parent on the same approved branch. It cannot fork again. For merge_back, supply your fork as threadId and its idle parent as targetThreadId. Clear the target draft and queue first. The next ordinary prompt gets filtered excerpts. An Globe worktree requires desktop approval and its latest saved reply. Keep it and all managed nested repositories clean and unchanged through first send and merge-back. The fork uses the project folder and a fresh session. Use status for receipts. Reuse clientRequestId for an exact retry.",
            json!({"environmentId":super::read_environment(),"threadId":id,"targetThreadId":id,"clientRequestId":request,
                "targetRepositoryPath":{"type":"string","minLength":1,"pattern":"^/"},
                "title":{"type":"string","minLength":1,"maxLength":120},
                "action":{"type":"string","enum":["fork","merge_back","status"]},
                "sourcePoint":{"type":"object","additionalProperties":false,"required":["type"],
                    "properties":{"type":{"type":"string","enum":["latest_stable","run","checkpoint"]},"runId":id,"checkpointId":id}}}),
            &["action"],
        ),
        mutation(
            "t3_thread_update",
            "Rename a thread with title, or regenerate a title locally from the first prompt without passing title. Omit threadId for this thread. Workspace and branch stay unchanged.",
            json!({"environmentId":local,"threadId":id,"action":{"type":"string","enum":["rename","regenerate_title"]},
                "title":{"type":"string","minLength":1,"maxLength":120},"clientRequestId":request}),
            &["action"],
        ),
        mutation(
            "t3_thread_interrupt",
            "Interrupt a run in an independent thread you launched. Supply runId to avoid stopping a later reply. With stop=true, stop the entire thread including watches and hold the queue, ignoring runId. Use task_cancel for a delegated child.",
            json!({"environmentId":local,"threadId":id,"runId":id,"stop":{"type":"boolean"},
                "reason":{"type":"string","maxLength":2000},"clientRequestId":request}),
            &["threadId"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::mcp::invocation;

    #[test]
    fn thread_transfer_repository_never_falls_back_to_the_project_on_invalid_input() {
        for value in [json!(null), json!(""), json!("relative")] {
            let args = json!({"action":"fork","targetRepositoryPath":value});
            assert!(invocation("t3_thread_transfer", args).is_none());
        }
    }

    #[test]
    fn model_options_never_change_permissions_or_start_a_command() {
        for options in [
            json!({"sandbox":false}),
            json!({"program":"/bin/sh"}),
            json!({"effort":"high","reasoningEffort":"low"}),
        ] {
            let args = json!({"modelSelection":{"instanceId":"codex","model":"default","options":options}});
            assert!(invocation("t3_thread_configure", args).is_none());
        }
    }
}
