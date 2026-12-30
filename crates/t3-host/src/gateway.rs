//! The outside-agent endpoint has no calling thread. Only tools declared here
//! can reach a project, including when a client skips discovery.
mod actions;
mod import;
mod read;
#[cfg(test)]
mod tests;
mod threads;
mod wait;

use crate::{Fault, Shared, ids, projection, uploads::agent};
use actions::Change;
pub(crate) use actions::Session;
use async_io::Timer;
use futures_lite::FutureExt;
use globe_core::thread_group::ThreadGroup;
use globe_engine::{
    accounts::Provider,
    engine::{Space, cli::widgets},
};
use serde_json::{Value, json};
use std::{sync::LazyLock, time::Duration};

type Reply = Result<Value, &'static str>;
const DEFAULT_WAIT_MS: u64 = 30_000;
pub(crate) const MAX_WAIT_MS: u64 = 45_000;
const INVALID: &str = "Invalid arguments for this tool.";
const MISSING: &str = "The requested resource is not available in this project.";
const DENIED: &str = "This tool is not available with this grant.";

fn error(fault: Fault) -> &'static str {
    match fault {
        Fault::Denied => DENIED,
        Fault::Missing => MISSING,
        Fault::Invalid => INVALID,
        Fault::Busy => "The thread or host is busy.",
        Fault::Stale => "The thread or its settings changed. Read the thread again.",
        Fault::Unsupported => "This operation is unavailable on the native host.",
        Fault::Unavailable => "The host could not complete the request.",
        Fault::Unknown => "Delivery is uncertain. Check the thread before retrying.",
    }
}

#[derive(Clone, Copy)]
enum Tool {
    Projects,
    Project,
    Capabilities,
    Environment,
    Links,
    Theme,
    Widgets,
    Import,
    Transfer,
    List,
    Read,
    Search,
    Wait,
    Workflow,
    Queue,
    Configuration,
    Change(Change),
}

struct Definition {
    tool: Tool,
    name: &'static str,
    schema: Value,
}

impl Definition {
    fn available(&self, shared: &Shared) -> bool {
        if shared.gateway.receive_patches && matches!(self.tool, Tool::Change(_) | Tool::Queue) {
            return false;
        }
        match self.tool {
            Tool::Change(Change::SetWidget | Change::DeleteWidget) => managed_operator(shared),
            Tool::Transfer => shared.gateway.context_transfers && managed_operator(shared),
            Tool::Change(
                Change::PrepareUpload | Change::DiscardUpload | Change::SendAttachments,
            ) => shared.attachment_grant().is_some(),
            Tool::Change(Change::Group) => {
                shared.access.operate && shared.engine.thread_groups_enabled()
            }
            Tool::Change(_) | Tool::Queue => shared.access.operate,
            Tool::Import => import::source(shared).is_some(),
            Tool::Theme => {
                !shared.guest
                    && shared.access.scopes().contains(&crate::outside::READ)
                    && shared.engine.can_read_project_theme(&shared.project)
            }
            Tool::Workflow | Tool::Widgets => {
                !shared.guest && shared.access.scopes().contains(&crate::outside::READ)
            }
            Tool::Projects
            | Tool::Project
            | Tool::Capabilities
            | Tool::Environment
            | Tool::Links
            | Tool::List
            | Tool::Read
            | Tool::Search
            | Tool::Wait => true,
            Tool::Configuration => !shared.access.operate,
        }
    }

    fn check(&self, args: &mut Value) -> Result<(), &'static str> {
        let fields = args.as_object().ok_or(INVALID)?;
        if matches!(self.tool, Tool::Change(Change::Launch)) {
            match fields.get("message") {
                Some(Value::String(text))
                    if text
                        .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                        .is_empty() =>
                {
                    return Err("Supply a nonblank message or omit it to create an idle thread.");
                }
                None if fields.contains_key("outputSchema") => {
                    return Err("outputSchema requires a message.");
                }
                _ => {}
            }
        }
        let input = &self.schema["inputSchema"];
        if input["required"].as_array().is_some_and(|required| {
            required
                .iter()
                .any(|key| !fields.contains_key(key.as_str().unwrap_or_default()))
        }) {
            return Err(INVALID);
        }
        for (key, value) in fields {
            let rule = &input["properties"][key];
            let valid = match rule["type"].as_str() {
                None if matches!(self.tool, Tool::Workflow)
                    && matches!(key.as_str(), "value" | "input") =>
                {
                    true
                }
                None if rule["type"] == json!(["string", "null"]) => {
                    value.is_null()
                        || value.as_str().is_some_and(|s| {
                            !s.trim().is_empty() && !s.contains('\0') && s.len() <= 256
                        })
                }
                Some("string")
                    if matches!(self.tool, Tool::Change(Change::SendAttachments))
                        && key == "message"
                        && value == "" =>
                {
                    true
                }
                Some("string") if matches!(self.tool, Tool::Workflow) && key == "reason" => value
                    .as_str()
                    .is_some_and(|s| !s.contains('\0') && s.len() <= 4096),
                Some("string") => value.as_str().is_some_and(|s| {
                    !s.trim().is_empty()
                        && !s.contains('\0')
                        && rule["maxLength"]
                            .as_u64()
                            .is_none_or(|n| s.encode_utf16().count() <= n as usize)
                }),
                Some("boolean") => value.is_boolean(),
                Some("integer") => value
                    .as_i64()
                    .is_some_and(|i| i >= rule["minimum"].as_i64().unwrap_or(0)),
                Some("object") => value.is_object(),
                Some("array")
                    if matches!(self.tool, Tool::Change(Change::SetWidget))
                        && key == "elements" =>
                {
                    value
                        .as_array()
                        .is_some_and(|elements| (1..=12).contains(&elements.len()))
                }
                Some("array")
                    if matches!(self.tool, Tool::Change(Change::SendAttachments))
                        && key == "attachments" =>
                {
                    value
                        .as_array()
                        .is_some_and(|items| (1..=agent::LIMIT).contains(&items.len()))
                }
                Some("array") if matches!(self.tool, Tool::Import) && key == "messages" => {
                    value.is_array()
                }
                Some("array") => value.as_array().is_some_and(|items| {
                    items.len() <= 10
                        && rule["items"]["enum"]
                            .as_array()
                            .is_some_and(|allowed| items.iter().all(|v| allowed.contains(v)))
                }),
                _ => false,
            };
            if !valid
                || rule["enum"]
                    .as_array()
                    .is_some_and(|allowed| !allowed.contains(value))
            {
                return Err(INVALID);
            }
        }
        if let Some(Value::String(key)) = args.get_mut("clientRequestId") {
            *key = key.trim().to_owned();
        }
        // Older MCP clients used provider and null options. Resolve both
        // forms before computing the retry fingerprint.
        if let Some(Value::Object(model)) = args.get_mut("modelSelection") {
            if let Some(provider) = model.remove("provider").filter(|v| !v.is_null()) {
                if model
                    .get("instanceId")
                    .is_some_and(|id| !id.is_null() && id != &provider)
                {
                    return Err(INVALID);
                }
                model.insert("instanceId".into(), provider);
            }
            if model.get("options").is_some_and(|options| {
                options.is_null()
                    || options.as_object().is_some_and(|o| o.is_empty())
                    || options.as_array().is_some_and(Vec::is_empty)
            }) {
                model.remove("options");
            }
        }
        Ok(())
    }
}

static TOOLS: LazyLock<Vec<Definition>> = LazyLock::new(|| {
    let mut tools = Vec::new();
    let id = json!({"type":"string","minLength":1,"maxLength":256});
    let cursor = json!({"type":"integer","minimum":0});
    let limit = json!({"type":"integer","minimum":1,"maximum":100});
    let flag = json!({"type":"boolean"});
    let disabled = json!({"type":"boolean","enum":[false]});
    let title = json!({"type":"string","minLength":1,"maxLength":120});
    let message = json!({"type":"string","minLength":1,"maxLength":120000});
    let mut add = |tool: Tool,
                   name: &'static str,
                   description: &str,
                   mut fields: Value,
                   required: &[&str]| {
        fields["environmentId"] = id.clone();
        let write = matches!(
            tool,
            Tool::Change(_) | Tool::Queue | Tool::Import | Tool::Transfer
        );
        let schema = json!({
            "name":name, "description":description,
            "inputSchema":{"type":"object","properties":fields,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":!write,"destructiveHint":write,"openWorldHint":write}
        });
        tools.push(Definition { tool, name, schema });
    };
    add(
        Tool::Projects,
        "t3_project_list",
        "List the project shared with this connection.",
        json!({"cursor":cursor,"limit":limit}),
        &[],
    );
    add(
        Tool::Project,
        "t3_project_read",
        "Read the shared project and its default model.",
        json!({"projectId":id}),
        &["projectId"],
    );
    add(
        Tool::Capabilities,
        "orchestrator_capabilities",
        "List built-in providers and their models. Use search to match model IDs and labels.",
        json!({"search":{"type":"string","minLength":1,"maxLength":200},"refresh":flag}),
        &[],
    );
    add(
        Tool::Environment,
        "t3_environment_read",
        "Read this native server's identity, platform and defaults.",
        json!({}),
        &[],
    );
    add(
        Tool::Links,
        "t3_environment_links",
        "Check which environments are reachable with this connection.",
        json!({}),
        &[],
    );
    add(
        Tool::Transfer,
        "t3_thread_transfer",
        "Fork completed text from an idle project-folder conversation launched with this grant. Use action fork, threadId and clientRequestId. Optionally select a completed run by runId. An exact retry recovers the same idle fork. No turn starts and no files move. Use status with only threadId to see transfer receipts for that thread.",
        json!({"action":{"type":"string","enum":["fork","status","merge_back"]},"threadId":id,"targetThreadId":id,
            "title":title,"clientRequestId":id,
            "sourcePoint":{"type":"object","properties":{"type":{"type":"string","enum":["latest_stable","run"]},"runId":id},
                "required":["type"],"additionalProperties":false}}),
        &["action", "threadId"],
    );
    add(
        Tool::Import,
        "t3_thread_import",
        "Receive reviewed exchanges from this grant’s paired Globe environment in an idle, manual-approval thread. An optional continuationPrompt stays in the desktop composer as an unsent draft. Retry with the same source, title, messages and draft.",
        import::fields(&id, &title, &message),
        &["environmentId", "projectId", "source", "messages", "title"],
    );
    add(
        Tool::Theme,
        "t3_theme_read",
        "Read the host's saved Globe appearance, sidebar row layout and palette list with this project's read grant. Pass a returned themeId for its colors. Custom names and IDs are private. This connection cannot change themes.",
        json!({"themeId":{"type":"string","maxLength":48,"pattern":"^[a-z0-9][a-z0-9-]{0,47}$"}}),
        &[],
    );
    add(
        Tool::Widgets,
        "t3_widget_list",
        "List the shared project’s visible Home Screen widgets, newest first. Use limit and cursor for smaller pages.",
        json!({"cursor":cursor,"limit":limit}),
        &[],
    );
    let version = json!({"type":"string","maxLength":24,"description":"The exact updatedAt from t3_widget_list."});
    let mut widget = widgets::display_fields();
    widget["threadId"] = id.clone();
    widget["clientRequestId"] = id.clone();
    widget["expectedUpdatedAt"] = version.clone();
    add(
        Tool::Change(Change::SetWidget),
        "t3_widget_set",
        "Create a Home Screen widget on a visible supervised thread outside Plan mode. Use only text, gauges, lists and counters, without credentials. To replace one, keep its threadId and pass id and expectedUpdatedAt from t3_widget_list. Omit both to create. Reuse clientRequestId only for an exact retry.",
        widget,
        &["threadId", "clientRequestId", "title", "elements"],
    );
    add(
        Tool::Change(Change::DeleteWidget),
        "t3_widget_delete",
        "Delete a Home Screen widget only when the user asks. Use the original supervised threadId, id and updatedAt as expectedUpdatedAt from t3_widget_list. Widgets with buttons or rows cannot be changed. Reuse clientRequestId only for an exact retry.",
        json!({"id":widgets::id_schema(),"threadId":id,"clientRequestId":id,"expectedUpdatedAt":version}),
        &["threadId", "clientRequestId", "id", "expectedUpdatedAt"],
    );
    add(
        Tool::List,
        "t3_thread_list",
        "List visible threads newest first. Pass projectId or allProjects. Use the original clientRequestId to find a launch whose reply was lost. An empty list can mean it is still starting.",
        json!({"projectId":id,"allProjects":flag,"clientRequestId":id,"titleContains":id,"settled":flag,
            "archived":flag,"snoozed":flag,"includeSubagents":flag,"cursor":cursor,"limit":limit,
            "statuses":{"type":"array","maxItems":10,"items":{"type":"string","enum":["idle","preparing","queued","starting","running","waiting","completed","interrupted","failed","cancelled","rolled_back"]}}}),
        &[],
    );
    add(
        Tool::Read,
        "t3_thread_read",
        "Read visible messages or activity. The default page is the latest. Use earlierPosition as beforePosition for older items, or start at afterPosition -1 and follow nextPosition. Continue long text with itemId and nextTextOffset as textOffset.",
        json!({"threadId":id,"itemId":id,"textOffset":cursor,"view":{"type":"string","enum":["messages","activity"]},
            "afterPosition":{"type":"integer","minimum":-1},"beforePosition":cursor,"limit":limit,
            "runLimit":{"type":"integer","minimum":1,"maximum":50},
            "maxCharsPerItem":{"type":"integer","minimum":1,"maximum":20000}}),
        &["threadId"],
    );
    add(
        Tool::Search,
        "t3_thread_search",
        "Search visible titles, branches and recent messages within the shared project.",
        json!({"projectId":id,"query":{"type":"string","minLength":2,"maxLength":200},
            "limit":{"type":"integer","minimum":1,"maximum":50}}),
        &["query"],
    );
    add(
        Tool::Wait,
        "t3_thread_wait",
        "Wait for a run to finish or need input. Omit runId for the latest run. Set untilDelegatedWorkSettled to include delegated and background work. resultRun identifies the final turn. Set untilOutput for a structured result requested by this grant, even if a later turn submits it. If timedOut is true, call again with the same runId.",
        json!({"threadId":id,"runId":id,"timeoutMs":{"type":"integer","minimum":0,"default":DEFAULT_WAIT_MS,"maximum":MAX_WAIT_MS},
            "untilDelegatedWorkSettled":flag,"untilOutput":flag}),
        &["threadId"],
    );
    add(
        Tool::Workflow,
        "t3_workflow",
        "Inspect workflow status in the shared project. Use list for newest runs, optionally filtered by status. Page with limit and pass the last runId as before when more is true. For skipped runs, set status to skipped. Use read with runId for step progress. Thread-private runs, prompts, inputs and results are withheld.",
        json!({"action":{"type":"string","enum":["list","read","cancel","signal","start","define","get","delete","startDraft"]},
            "source":{"type":"string","minLength":1,"maxLength":65536,"description":"Workflow source for define, up to 64 KiB."},
            "version":{"type":"integer","minimum":1},
            "clientRequestId":{"type":"string","minLength":1,"maxLength":256,
                 "description":"Unique for each define or startDraft. Reuse only to retry that exact request."},
            "workflow":{"type":"string","pattern":"^[a-zA-Z0-9_-]{1,64}$","minLength":1,"maxLength":64},
            "input":{"description":"JSON input for start, up to 64 KiB and 16 levels deep.","default":{}},
            "idempotencyKey":{"type":"string","minLength":1,"maxLength":256,
                "description":"Reuse with the same workflow and input to recover the run. Use a new key for each new run."},
            "wait":{"type":"string","pattern":"^[a-zA-Z0-9_-]{1,64}$","minLength":1,"maxLength":64},
            "value":{},"signalId":{"type":"string","minLength":1,"maxLength":256,
                "description":"Reuse for an exact retry within seven days. Give each new signal a new ID."},
            "reason":{"type":"string","maxLength":4096},
            "runId":id,"before":id,"limit":{"type":"integer","minimum":1,"maximum":500},
            "status":{"type":"string","enum":["running","waiting","paused","completed","stopped","skipped","cancelled"]}}),
        &["action"],
    );
    add(
        Tool::Queue,
        "t3_queue",
        "Manage MCP follow-ups in a supervised thread. Use the queued runId from t3_thread_send or list. Edit keeps attachments. Reorder before beforeRunId (null moves to the end). To steer, use the first message and a live targetRunId.",
        json!({"threadId":id,"action":{"type":"string","enum":["list","read","edit","cancel","reorder","promote_to_steer"]},
            "queuedRunId":id,"cursor":cursor,"limit":limit,"targetRunId":id,
            "text":{"type":"string","maxLength":100000},"beforeRunId":{"type":["string","null"]}}),
        &["threadId", "action"],
    );
    let model = json!({"type":"object","additionalProperties":false,"required":["instanceId","model"],
                "properties":{"instanceId":{"type":"string","enum":["codex","claudeAgent"]},"model":id,
                    "options":{"anyOf":[{"type":"array","maxItems":0},{"type":"object","maxProperties":0}]}}});
    add(
        Tool::Change(Change::Configure),
        "t3_thread_configure",
        "Read the thread configuration. Set modelSelection to choose a built-in model for the next prompt on an idle supervised thread with an empty queue.",
        json!({"threadId":id,"modelSelection":model,"clientRequestId":id}),
        &["threadId"],
    );
    add(
        Tool::Configuration,
        "t3_thread_configure",
        "Read a thread's current provider, model and modes.",
        json!({"threadId":id}),
        &["threadId"],
    );
    add(
        Tool::Change(Change::Launch),
        "t3_thread_launch",
        "Create a supervised thread in the shared project. Omit message for an idle thread. Use the same grant to start it with t3_thread_send. Choose a built-in model from orchestrator_capabilities or use the project default. With a message, use outputSchema to request a structured result, then wait with untilOutput and the launch runId. A worktree starts at local HEAD. Reuse clientRequestId only for an exact retry.",
        json!({"projectId":id,"title":title,"message":message,"clientRequestId":id,
            "outputSchema":{"type":"object"},"scratch":disabled,"generateTitle":disabled,"notifyOnCompletion":disabled,
            "runtimeMode":{"type":"string","enum":["approval-required"]},"interactionMode":{"type":"string","enum":["default","plan"]},
            "modelSelection":model,
            "workspaceStrategy":{"type":"object","additionalProperties":false,"required":["type"],
                "properties":{"type":{"type":"string","enum":["root","worktree"]},
                    "baseRef":{"type":"string","enum":["HEAD"]},"startFromOrigin":disabled}}}),
        &["projectId", "title"],
    );
    add(
        Tool::Change(Change::Send),
        "t3_thread_send",
        "Send to a supervised thread. Auto steers a live Codex turn when possible and queues otherwise. Queue waits. Steer interrupts and replaces a Claude turn. Restart requires a running turn. Reuse clientRequestId only for an exact retry.",
        json!({"threadId":id,"message":message,"mode":{"type":"string","enum":["auto","queue","steer","restart"]},
            "clientRequestId":id,"freshContext":disabled}),
        &["threadId", "message"],
    );
    let mut upload = json!({
        "type":{"type":"string","enum":["image","file"]},
        "name":{"type":"string","minLength":1,"maxLength":255},
        "mimeType":{"type":"string","minLength":1,"maxLength":100},
        "sizeBytes":{"type":"integer","minimum":1,"maximum":globe_core::session::attachments::MAX_BYTES}
    });
    add(
        Tool::Change(Change::PrepareUpload),
        "t3_attachment_prepare_upload",
        "Prepare a file for one supervised thread outside Plan mode. POST exactly sizeBytes to the private one-use uploadUrl without an Authorization header. Use type file for documents or image for PNG or JPEG up to 3,700,000 bytes. Send with t3_thread_send_attachments within five minutes.",
        json!({"threadId":id,"upload":{"type":"object","additionalProperties":false,
            "properties":upload,"required":["name","mimeType","sizeBytes"]}}),
        &["threadId", "upload"],
    );
    add(
        Tool::Change(Change::DiscardUpload),
        "t3_attachment_discard",
        "Discard a pending upload prepared with this grant.",
        json!({"attachmentId":id}),
        &["attachmentId"],
    );
    upload["id"] = id.clone();
    add(
        Tool::Change(Change::SendAttachments),
        "t3_thread_send_attachments",
        "Send pending uploads to the supervised thread named at preparation. Use each attachmentId as id and repeat its exact upload metadata. The total limit is 30 MiB. Keep clientRequestId and all arguments unchanged for a retry.",
        json!({"threadId":id,"clientRequestId":id,"message":{"type":"string","maxLength":120000},
        "attachments":{"type":"array","minItems":1,"maxItems":agent::LIMIT,"items":{
            "type":"object","additionalProperties":false,"properties":upload,"required":["type","id","name","mimeType","sizeBytes"]
        }}}),
        &["threadId", "attachments"],
    );
    add(
        Tool::Change(Change::Interrupt),
        "t3_thread_interrupt",
        "Interrupt the active supervised run and hold its queue. Include runId to avoid stopping a newer turn.",
        json!({"threadId":id,"runId":id,"clientRequestId":id,"stop":disabled,
            "reason":{"type":"string","maxLength":2000}}),
        &["threadId"],
    );
    add(
        Tool::Change(Change::ForceStop),
        "t3_thread_force_stop",
        "Use only when the user asks to force stop a supervised thread after it ignores Stop. This ends its agent process. Pass the runId that ignored Stop. A newer run is protected. For a delegate, use task_cancel.",
        json!({"threadId":id,"runId":id}),
        &["threadId", "runId"],
    );
    add(
        Tool::Change(Change::Rename),
        "t3_thread_update",
        "Rename a visible supervised thread.",
        json!({"threadId":id,"action":{"type":"string","enum":["rename"]},"title":title,"clientRequestId":id}),
        &["threadId", "action", "title"],
    );
    add(
        Tool::Change(Change::Organize),
        "t3_thread_organize",
        "Pin or unpin a visible supervised thread.",
        json!({"threadId":id,"action":{"type":"string","enum":["pin","unpin"]}}),
        &["threadId", "action"],
    );
    add(
        Tool::Change(Change::Group),
        "t3_thread_group",
        "Group or ungroup one visible supervised thread. To join, pass action group with the group object from t3_thread_list, or supply a new ID, name and optional icon. A rename affects only this thread. Use action ungroup without a group before changing IDs. Reuse clientRequestId for an exact retry.",
        json!({"threadId":id,"clientRequestId":id,"action":{"type":"string","enum":["group","ungroup"]},
            "group":ThreadGroup::schema()}),
        &["threadId", "action"],
    );
    add(
        Tool::Change(Change::Question),
        "t3_pending_request",
        "List, read or answer a pending question. Answer each question ID with the offered value or values. Only the user can grant permissions.",
        json!({"threadId":id,"action":{"type":"string","enum":["list","read","respond"]},
            "requestId":id,"answers":{"type":"object","additionalProperties":{"anyOf":[{"type":"string"},{"type":"array","items":{"type":"string"}}]}}}),
        &["threadId", "action"],
    );
    tools
});

fn managed_operator(shared: &Shared) -> bool {
    shared.managed
        && shared.access.operate
        && !shared.guest
        && shared.gateway.import_from.is_none()
        && shared.grant.as_ref().is_some_and(|grant| {
            grant.operate && grant.live() && std::sync::Arc::ptr_eq(&grant.session, &shared.gateway)
        })
        && shared.engine.can_operate_project(&shared.project)
}

fn can_control_workflows(shared: &Shared) -> bool {
    shared.access.operate
        && !shared.guest
        && shared.gateway.import_from.is_none()
        && shared.engine.can_control_project_workflows(&shared.project)
}

fn workflow_author(shared: &Shared) -> Option<uuid::Uuid> {
    shared
        .gateway
        .workflow_author
        .filter(|_| managed_operator(shared) && can_control_workflows(shared))
}

fn can_refresh(shared: &Shared) -> bool {
    shared.access.operate && !shared.guest && !shared.gateway.receive_patches
}

pub(crate) fn catalog(shared: &Shared) -> Vec<Value> {
    TOOLS
        .iter()
        .filter(|entry| entry.available(shared))
        .map(|entry| {
            let mut schema = entry.schema.clone();
            if shared.gateway.interactive_widgets {
                match entry.tool {
                    Tool::Change(Change::SetWidget) => {
                        schema["inputSchema"]["properties"]["elements"] =
                            widgets::set_schema()["properties"]["elements"].take();
                        schema["description"] = json!("Create a Home Screen widget in a visible supervised thread launched with this grant, outside Plan mode. Buttons and rows are allowed. Never include credentials. Only a user tap activates a button. Use an existing project task that starts in the project folder or targets this thread. To replace a widget, keep its threadId and pass id and expectedUpdatedAt from t3_widget_list. Omit both to create. Reuse clientRequestId only for an exact retry.");
                    }
                    Tool::Change(Change::DeleteWidget) => {
                        schema["description"] = json!("Delete a Home Screen widget only when the user asks, in a visible supervised thread launched with this grant. Use its original threadId, id and updatedAt as expectedUpdatedAt from t3_widget_list. Reuse clientRequestId only for an exact retry.");
                    }
                    _ => {}
                }
            }
            if matches!(entry.tool, Tool::Import) {
                if shared.gateway.receive_patches {
                    if let Value::String(description) = &mut schema["description"] {
                        description.push_str(" An optional gitPatch is appended to the unsent draft. Send a reviewed unified diff and its full Git base hash. Nothing is applied.");
                    }
                } else if let Some(fields) = schema["inputSchema"]["properties"].as_object_mut() {
                    fields.remove("gitPatch");
                }
            }
            if matches!(entry.tool, Tool::Workflow) {
                let control = can_control_workflows(shared);
                if control {
                    schema["annotations"] = json!({"readOnlyHint":false,"destructiveHint":true,"openWorldHint":true});
                    if let Value::String(description) = &mut schema["description"] {
                        if shared.managed {
                            description.push_str(" To start the latest saved version, pass action start, workflow, idempotencyKey and optional input. Only fixed plans with local calculations, sleeps and direct waits qualify. No agents, child runs, questions, shared store, channels, hooks or schedules.");
                        }
                        description.push_str(" Cancel a top-level run by runId with an optional reason. Stop active agents and children on the host. Signal an open JSON wait on a top-level run with runId, exact wait name and value. Only runs with local calculations, sleeps or direct waits remaining qualify. Questions and channel delivery are unavailable.");
                    }
                }
                if workflow_author(shared).is_some() {
                    if let Value::String(description) = &mut schema["description"] {
                        description.push_str(" This grant also has private drafts for immediate calculations only. Use define with source, then get, startDraft or delete with workflow and version. Include clientRequestId for define and startDraft. Drafts take no input, are never published, and expire with this grant.");
                    }
                } else if let Some(fields) = schema["inputSchema"]["properties"].as_object_mut() {
                    for key in ["source","version","clientRequestId"] {
                        fields.remove(key);
                    }
                    if !control || !shared.managed {
                        for key in ["workflow", "input", "idempotencyKey"] {
                            fields.remove(key);
                        }
                    }
                    fields["action"]["enum"] = if !control {
                        for key in ["reason", "signalId", "wait", "value"] {
                            fields.remove(key);
                        }
                        json!(["list","read"])
                    } else if shared.managed {
                        json!(["list","read","cancel","signal","start"])
                    } else {
                        json!(["list","read","cancel","signal"])
                    };
                }
            }
            if matches!(entry.tool, Tool::Transfer) {
                if shared.gateway.context_merge {
                    schema["description"] = json!(format!(
                        "{} For merge_back, supply the fork as threadId, its original parent as targetThreadId, a specific run sourcePoint and clientRequestId. The parent's next message gets the new text once. No Git changes.",
                        schema["description"].as_str().unwrap_or_default()
                    ));
                } else {
                    let fields = &mut schema["inputSchema"]["properties"];
                    fields["action"]["enum"] = json!(["fork","status"]);
                    if let Some(properties) = fields.as_object_mut() {
                        properties.remove("targetThreadId");
                    }
                }
            }
            if matches!(entry.tool, Tool::Theme) {
                schema["annotations"]["idempotentHint"] = json!(true);
            }
            if matches!(entry.tool, Tool::Capabilities) {
                if can_refresh(shared) {
                    schema["inputSchema"]["properties"]["refresh"]["description"] =
                        json!("Re-probe the installed built-in providers for available models.");
                    schema["annotations"]["readOnlyHint"] = json!(false);
                    schema["annotations"]["openWorldHint"] = json!(true);
                } else {
                    schema["inputSchema"]["properties"]["refresh"]["enum"] = json!([false]);
                }
            }
            schema
        })
        .collect()
}

pub(crate) async fn call(
    shared: &Shared,
    name: &str,
    mut args: Value,
) -> Result<Value, &'static str> {
    let entry = TOOLS
        .iter()
        .find(|entry| entry.name == name && entry.available(shared))
        .ok_or(DENIED)?;
    entry.check(&mut args)?;
    if args
        .get("environmentId")
        .is_some_and(|id| id != &shared.environment)
        || args
            .get("projectId")
            .is_some_and(|id| id != &shared.project)
    {
        return Err(MISSING);
    }
    let space = shared.space().ok_or(MISSING)?;
    let thread = || args["threadId"].as_str().ok_or(INVALID);
    match entry.tool {
        Tool::Projects => {
            let first = args["cursor"].as_u64().unwrap_or(0) == 0;
            let projects: Vec<_> = first.then(|| project(&space)).into_iter().collect();
            Ok(json!({"projects":projects,"nextCursor":null}))
        }
        Tool::Project => Ok(project(&space)),
        Tool::Capabilities => {
            if args["refresh"] == true {
                if !can_refresh(shared) {
                    return Err(DENIED);
                }
                return bounded(refresh(shared, &space, &args), Fault::Unavailable).await;
            }
            Ok(capabilities(shared, &args))
        }
        Tool::Environment => {
            let descriptor = shared.descriptor();
            let mut value = json!({"environmentId":shared.environment,"label":descriptor["label"],
                "serverVersion":descriptor["serverVersion"],"platform":descriptor["platform"],
                "preferences":{"environmentName":descriptor["label"],"defaultThreadEnvMode":"worktree",
                    "newWorktreesStartFromOrigin":false,"enableProviderUpdateChecks":false,
                    "backgroundActivity":{"profile":"balanced"},"sourceControlWritingStyle":{
                        "mode":"repo_conventions","followChangeRequestTemplates":true,"customInstructions":"","truncated":false}}});
            if shared.gateway.context_transfers && managed_operator(shared) {
                value["contextTransfers"] = json!({"projectId":shared.project});
                if shared.gateway.context_merge {
                    value["contextMerge"] = json!({"projectId":shared.project});
                }
            }
            if let Some(source) = import::source(shared) {
                value["handoff"] = json!({"sourceEnvironmentId":source,"projectId":shared.project});
                value["handoffContinuation"] = json!("draft");
                if shared.gateway.receive_patches {
                    value["handoffPatch"] = json!("draft");
                    value["handoffRepositories"] = json!("draft");
                }
            }
            Ok(value)
        }
        Tool::Transfer => bounded(transfer(shared, &space, args), Fault::Unknown).await,
        Tool::Import => bounded(import::receive(shared, &space, args), Fault::Unknown).await,
        Tool::Links => Ok(json!({"environmentId":shared.environment,"links":[],
            "notListed":"This connection is limited to the shared project on this server."})),
        Tool::Theme => bounded(theme(shared, &space, args), Fault::Unavailable).await,
        Tool::Widgets => bounded(read::widgets(shared, &space, &args), Fault::Unavailable).await,
        Tool::List => threads::list(shared, &space, &args),
        Tool::Configuration => threads::configuration(shared, &space, thread()?),
        Tool::Change(Change::Configure) if args.get("modelSelection").is_none() => {
            threads::configuration(shared, &space, thread()?)
        }
        Tool::Search => bounded(threads::search(shared, &space, &args), Fault::Unavailable).await,
        Tool::Read => bounded(read::read(shared, thread()?, &args), Fault::Unavailable).await,
        Tool::Wait => wait::wait(shared, &space, thread()?, &args).await,
        Tool::Workflow => {
            let timeout = if workflow_control(&args) {
                Fault::Unknown
            } else {
                Fault::Unavailable
            };
            bounded(workflow(shared, &space, args), timeout).await
        }
        Tool::Queue => wait::queue(shared, &space, thread()?, &args),
        Tool::Change(change) => {
            bounded(actions::apply(shared, &space, change, args), Fault::Unknown).await
        }
    }
}

async fn transfer(shared: &Shared, space: &Space, mut args: Value) -> Reply {
    args.as_object_mut().ok_or(INVALID)?.remove("environmentId");
    let scope = shared.clone();
    let target = space.clone();
    let value = shared
        .reads
        .perform(move |stop| {
            let grant = scope.grant.as_ref().ok_or(Fault::Denied)?;
            if !managed_operator(&scope) || scope.space().as_ref() != Some(&target) {
                return Err(Fault::Denied);
            }
            let live = || !stop.stopped() && grant.live();
            let owner = scope.gateway.owner();
            if args["action"] == "merge_back" {
                if !scope.gateway.context_merge {
                    return Err(Fault::Denied);
                }
                scope.engine.merge_supervised(&target, owner, args, live)
            } else {
                scope.engine.transfer_supervised(&target, owner, args, live)
            }
            .map_err(crate::operations::rejection)
        })
        .await
        .map_err(error)?;
    if !managed_operator(shared) || shared.space().as_ref() != Some(space) {
        return Err(MISSING);
    }
    Ok(value)
}

async fn theme(shared: &Shared, space: &Space, mut args: Value) -> Reply {
    args.as_object_mut().ok_or(INVALID)?.remove("environmentId");
    let query = serde_json::from_value(args).map_err(|_| INVALID)?;
    let engine = shared.engine.clone();
    let project = shared.project.clone();
    let value = shared
        .reads
        .perform(move |_| {
            engine
                .project_theme(&project, query)
                .map_err(|_| Fault::Unavailable)?
                .ok_or(Fault::Missing)
        })
        .await
        .map_err(error)?;
    if shared.space().as_ref() != Some(space) {
        return Err(MISSING);
    }
    Ok(value)
}

fn draft_action(args: &Value) -> bool {
    matches!(
        args["action"].as_str(),
        Some("define" | "get" | "delete" | "startDraft")
    )
}

pub(crate) fn workflow_control(args: &Value) -> bool {
    draft_action(args) || matches!(args["action"].as_str(), Some("cancel" | "signal" | "start"))
}

async fn workflow(shared: &Shared, space: &Space, mut args: Value) -> Reply {
    use globe_engine::engine::cli::workflows::{ProjectAuthor, ProjectControl, ProjectQuery};

    if args["limit"].as_u64().is_some_and(|limit| limit > 500) {
        return Err(INVALID);
    }
    let fields = args.as_object_mut().ok_or(INVALID)?;
    fields.remove("environmentId");
    for key in ["runId", "before", "signalId"] {
        if let Some(Value::String(id)) = fields.get_mut(key) {
            *id = id
                .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                .to_owned();
        }
    }
    let engine = shared.engine.clone();
    let value = if draft_action(&args) {
        let writer = workflow_author(shared).ok_or(DENIED)?;
        let command: ProjectAuthor = serde_json::from_value(args).map_err(|_| INVALID)?;
        let target = space.clone();
        let session = shared.gateway.clone();
        shared
            .reads
            .perform(move |stop| {
                engine
                    .author_project_workflow(
                        &target,
                        writer,
                        &session.workflow_drafts,
                        command,
                        stop,
                    )
                    .map_err(crate::operations::rejection)
            })
            .await
    } else if workflow_control(&args) {
        if !can_control_workflows(shared) || (args["action"] == "start" && !shared.managed) {
            return Err(DENIED);
        }
        let command: ProjectControl = serde_json::from_value(args).map_err(|_| INVALID)?;
        let target = space.clone();
        shared
            .reads
            .perform(move |stop| {
                engine
                    .control_project_workflow(&target, command, stop)
                    .map_err(crate::operations::rejection)
            })
            .await
    } else {
        let query: ProjectQuery = serde_json::from_value(args).map_err(|_| INVALID)?;
        let project = shared.project.clone();
        shared
            .reads
            .perform(move |_| {
                engine
                    .project_workflows(&project, query)
                    .map_err(|_| Fault::Unavailable)?
                    .ok_or(Fault::Missing)
            })
            .await
    }
    .map_err(error)?;
    if shared.space().as_ref() != Some(space) {
        return Err(MISSING);
    }
    Ok(value)
}

// Leave time for the HTTP response. A provider can accept a command after
// this future is dropped, so a timed-out write has an uncertain outcome.
async fn bounded(work: impl Future<Output = Reply>, timeout: Fault) -> Reply {
    work.or(async {
        Timer::after(Duration::from_secs(5)).await;
        Err(error(timeout))
    })
    .await
}

fn project(space: &Space) -> Value {
    let mut result = projection::project(space);
    result["deletedAt"] = Value::Null;
    result
}

async fn refresh(shared: &Shared, space: &Space, args: &Value) -> Reply {
    let engine = shared.engine.clone();
    let project = space.clone();
    shared
        .reads
        .perform(move |stop| {
            engine
                .refresh_builtin_models(&project, stop)
                .map_err(crate::operations::rejection)
        })
        .await
        .map_err(error)?;
    if shared.space().as_ref() != Some(space) {
        return Err(MISSING);
    }
    Ok(capabilities(shared, args))
}

fn capabilities(shared: &Shared, args: &Value) -> Value {
    let catalog = shared.engine.models();
    let query = args["search"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let operate = shared.access.operate && !shared.gateway.receive_patches;
    let providers = [Provider::Claude, Provider::Codex].map(|kind| {
        let instance = ids::instance(kind);
        let mut models = vec![json!({"id":"default","label":format!("{} default",kind.name())})];
        for group in catalog.groups().iter().filter(|g| g.provider == kind && g.backend.is_none()) {
            for entry in &group.entries {
                if entry.id != "default" && !entry.name.trim().is_empty() {
                    models.push(json!({"id": entry.id, "label": entry.name}));
                }
            }
        }
        models.retain(|model| ["id", "label"].iter().any(|field|
            model[*field].as_str().is_some_and(|s| s.to_lowercase().contains(&query))));
        let omitted = models.len().saturating_sub(100);
        models.truncate(100);
        json!({
            "providerInstanceId":instance,"driverKind":instance,"displayName":kind.name(),
            "models":models,"omittedModels":omitted,
            "runtimeModes":if operate { vec!["approval-required"] } else {vec![]},
            "canRunChildTask":false,"canRunCrossProviderChildTask":false,
            "constraints":[if operate {"Supervised top-level threads only."} else {"Read-only access."}]
        })
    });
    json!({
        "parentThreadId":null,"inheritedProviderInstanceId":null,"inheritedModel":null,
        "runtimeMode":"approval-required","interactionMode":"default","providers":providers,
        "features":{"appOwnedSubagents":false,"asyncPolling":true,"cancellation":operate,
            "batchThreadCreation":false,"threadManagement":operate,"incrementalThreadRead":true,
            "scheduledTasks":false,"maxBatchThreads":0}
    })
}
