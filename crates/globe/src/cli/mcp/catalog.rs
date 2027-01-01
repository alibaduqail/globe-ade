use serde_json::{Value, json};

mod controls;
pub(super) mod devices;
pub(super) mod discovery;
mod forge;
mod guides;
mod issues;
mod links;
mod project_clone;
mod project_create;
mod projects;
mod questions;
mod schedules;
mod search;
mod theme;
mod widgets;
mod workflows;

fn peer_id() -> Value {
    json!({"type":"string","pattern":"^globe-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$"})
}

fn read_environment() -> Value {
    json!({"anyOf":[{"const":"local"},peer_id()],"description":"Omit for this host. For a peer use its environmentId from t3_environment_links."})
}

pub(super) fn tools() -> Vec<Value> {
    let mut list = Vec::new();
    let mut add = |name: &str, description: &str, fields: Value, required: &[&str]| {
        list.push(json!({"name":name,"description":description,"inputSchema":{
            "type":"object","additionalProperties":false,"properties":fields,"required":required
        }}));
    };
    let string = json!({"type":"string","minLength":1});
    let mode = json!({"type":"string","enum":["async","wait"]});
    add(
        "request_secret",
        "Ask the user for private input in the desktop. For Android wireless pairing, use secretRef and pass the resulting reference to device_pair. For temporary local files choose file delivery, subject to separate consent. Never put a secret in the request.",
        json!({
            "label":string,"reason":string,"placeholder":string,"url":string,
            "timeoutMs":{"type":"integer","minimum":1000,"maximum":3600000},
            "delivery":{"type":"string","enum":["secretRef","file"]},
            "clientRequestId":string,
            "fields":{"type":"array","minItems":1,"maxItems":8,"items":{
                "type":"object","additionalProperties":false,"required":["name","label"],
                "properties":{
                    "name":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_]{0,31}$"},
                    "label":string,"placeholder":string,"secret":{"type":"boolean"},"optional":{"type":"boolean"}
                }
            }}
        }),
        &["label", "reason"],
    );
    add(
        "device_pair",
        "Offer Android wireless pairing with a one-use reference from request_secret. The user chooses the device address and confirms in Globe.",
        json!({"secretRef":{"type":"string","format":"uuid"}}),
        &["secretRef"],
    );
    let timeout = json!({"type":"integer","minimum":0,"maximum":45000});
    add(
        "schedule_task",
        "Open a schedule draft for this thread. The user must confirm it in Globe. Choose exactly one local time, interval, or daily time. Weekdays use Sunday = 0.",
        json!({
            "title":string,"prompt":string,
            "once":{"type":"string","description":"YYYY-MM-DD HH:MM"},
            "everyMinutes":{"type":"integer","minimum":1},
            "daily":{"type":"string","description":"HH:MM"},
            "weekdays":{"type":"array","items":{"type":"integer","minimum":0,"maximum":6}}
        }),
        &["title", "prompt"],
    );
    add(
        "orchestrator_capabilities",
        "List local providers, models and task limits.",
        json!({}),
        &[],
    );
    add(
        "delegate_task",
        "Start one supervised child with only the task text. Shared uses this checkout. Worktree starts from a local commit with no uncommitted edits. Wait returns on completion, a question or timeout. Async returns a task ID and wakes this thread on completion. Reuse clientRequestId for retries of the same task.",
        json!({
            "task":string, "title":string, "mode":mode, "timeoutMs":timeout,
            "clientRequestId":{"type":"string","minLength":1,"maxLength":256},
            "isolation":{"type":"string","enum":["shared","worktree"]},
            "target":{"type":"object","additionalProperties":false,"properties":{
                "driverKind":string, "model":string, "providerInstanceId":string, "effort":string}}
        }),
        &["task"],
    );
    add(
        "task_list",
        "List this thread's active and completed child tasks.",
        json!({}),
        &[],
    );
    add(
        "task_status",
        "Read one child task and its latest response.",
        json!({"taskId":string}),
        &["taskId"],
    );
    add(
        "task_cancel",
        "Stop a running child task.",
        json!({"taskId":string}),
        &["taskId"],
    );
    let request_id = json!({"type":"string","minLength":1,"maxLength":256});
    add(
        "t3_thread_launch",
        "Start an independent supervised thread in the current project only when the user requests a new thread. Use delegate_task for subagents. The default checkout is the project root. A worktree accepts HEAD or a local branch. Set outputSchema for a JSON result, then wait with untilOutput. Use clientRequestId for an exact retry.",
        json!({
            "projectId":string,"title":{"type":"string","minLength":1,"maxLength":120},"message":string,
            "outputSchema":{"type":"object","description":"JSON Schema for the result, up to 32,000 characters. Use local JSON Pointer references only."},
            "clientRequestId":request_id,
            "runtimeMode":{"type":"string","enum":["approval-required"]},
            "interactionMode":{"type":"string","enum":["default","plan"]},
            "modelSelection":{"type":"object","additionalProperties":false,"required":["instanceId","model"],
                "properties":{"instanceId":{"type":"string","enum":["codex","claudeAgent"]},"model":string}},
            "workspaceStrategy":{"type":"object","additionalProperties":false,"required":["type"],
                "properties":{"type":{"type":"string","enum":["root","worktree"]},
                    "branch":string,"baseRef":string,"startFromOrigin":{"type":"boolean","enum":[false]}}}
        }),
        &["title", "message"],
    );
    add(
        "create_threads",
        "Create independent threads when the user asks for new threads. Use delegate_task for subagents. Omit a prompt to leave a thread idle. Each thread uses the project folder unless you request a worktree with baseRef HEAD or a local branch. Retry the same ordered batch with the same clientRequestId to resume after a failure.",
        json!({
            "clientRequestId":request_id,
            "threads":{"type":"array","minItems":1,"maxItems":20,"items":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "prompt":{"type":"string","minLength":1,"maxLength":120000},
                    "title":{"type":"string","minLength":1,"maxLength":512},
                    "workspaceStrategy":{"type":"object","additionalProperties":false,"required":["type","baseRef"],
                        "properties":{"type":{"enum":["worktree"]},"baseRef":string,"startFromOrigin":{"enum":[false]}}},
                    "runtimeMode":{"type":"string","enum":["inherit","approval-required"]},
                    "interactionMode":{"type":"string","enum":["inherit","default","plan"]},
                    "target":{"type":"object","additionalProperties":false,"properties":{
                        "providerInstanceId":{"type":"string","enum":["codex","claudeAgent"]},
                        "driverKind":{"type":"string","enum":["codex","claude"]},"model":string,
                        "environmentId":{"type":"string","enum":["local"]},"projectId":string
                    }}
                }
            }}
        }),
        &["threads"],
    );
    add(
        "t3_environment_read",
        "Read this host’s public details and preferences, or those of an approved native peer.",
        json!({"environmentId":read_environment()}),
        &[],
    );
    add(
        "t3_environment_links",
        "List the read-only peers approved for this turn and check whether each answers. Desktop connections alone grant no access.",
        json!({}),
        &[],
    );
    add(
        "t3_environment_link",
        "Ask in the current full-access desktop chat for read-only access to one native Globe server for this turn. Use its exact signed-in server name from t3_mcp_servers_read with the local projectId as hint. This call waits for the decision. Never ask for a code or token.",
        json!({"hint":{"type":"string","pattern":"^[a-z][a-z0-9_-]{0,47}$"},"environmentId":peer_id(),"requestedAccess":{"const":"read-only"}}),
        &["hint"],
    );
    add(
        "t3_thread_handoff",
        "Ask the user to review a copy of completed exchanges on a linked Globe server with a receiving grant. Omit threadId for this chat or pass one idle supervised child you delegated, launched or forked. A selected child excludes inherited turns. Omit environmentId to let the user choose among linked servers, or link a signed-in server when none is active. Put remaining work in continuationPrompt for review as an unsent draft. For this chat only, if asked to include edits and the receiver permits patches, select up to 12 text files total. Use patchPaths for tracked edits against HEAD and newFilePaths for explicitly requested new files already staged and unchanged since staging. Use repositoryPatches only when the user asks to include edits from other approved project repositories as well. Include primary edits and up to three additional repositories, each with its absolute local repository path and its own relative lists. Only its folder name is sent. Omit empty lists. Never stage files just to send them. The diff goes into the reviewed draft. No files are applied and no agent starts.",
        json!({"threadId":{"type":"string","format":"uuid"},"environmentId":peer_id(),"projectId":{"type":"string","format":"uuid"},
            "continuationPrompt":{"type":"string","minLength":1,"maxLength":120000},
            "repositoryPatches":{"type":"array","minItems":1,"maxItems":3,"items":{"type":"object","additionalProperties":false,"required":["repository"],
                "properties":{"repository":{"type":"string","minLength":1},"patchPaths":handoff_paths(),"newFilePaths":handoff_paths()}}},
            "newFilePaths":handoff_paths(),"patchPaths":handoff_paths()}),
        &[],
    );
    add(
        "t3_environment_unlink",
        "Ask the user to revoke this turn's peer link. The project's separate MCP sign-in stays connected.",
        json!({"environmentId":peer_id()}),
        &["environmentId"],
    );
    add(
        "t3_thread_list",
        "Find local independent threads launched by this conversation. For a linked peer pass environmentId and either projectId or allProjects=true. Only limit and cursor are supported there.",
        json!({"projectId":string,"environmentId":read_environment(),"allProjects":{"type":"boolean"},"cursor":{"type":"integer","minimum":0},"clientRequestId":request_id,"limit":{"type":"integer","minimum":1,"maximum":100},
            "includeSettled":{"type":"boolean"},"includeArchived":{"type":"boolean"}}),
        &[],
    );
    add(
        "t3_thread_group",
        "Group this thread or one you started by topic. Omit threadId for this conversation. To join, pass action group and the group object from t3_thread_list, or create a new id and short name. A rename affects only this thread. Leave the current group with action ungroup before joining another. Use snooze with an optional future ISO timestamp in snoozedUntil, or unsnooze, to change the whole group.",
        json!({"threadId":string,"environmentId":{"const":"local"},"clientRequestId":string,
            "action":{"type":"string","enum":["group","ungroup","snooze","unsnooze"]},"snoozedUntil":{"type":"string","format":"date-time"},"group":globe_core::thread_group::ThreadGroup::schema()}),
        &["action"],
    );
    add(
        "t3_thread_organize",
        "Organize this thread or one you launched. Omit threadId for this thread. It settles or archives when the current turn succeeds unless a draft or queued message is waiting. Use unsettle or unarchive to cancel. Snooze accepts a future ISO timestamp in snoozedUntil.",
        json!({"threadId":string,"action":{"type":"string","enum":["settle","unsettle","reopen","pin","unpin","markRead","mark_unread","snooze","unsnooze","archive","unarchive"]},
            "snoozedUntil":{"type":"string","format":"date-time"}}),
        &["action"],
    );
    add(
        "t3_queue",
        "Manage queued follow-ups in this thread or a thread you started. List in delivery order with cursor and limit, then pass queuedRunId to read, edit text, cancel, reorder before beforeRunId (null moves to the end), or promote the first message to steer the live targetRunId. Edits keep attachments.",
        json!({"threadId":string,"action":{"type":"string","enum":["list","read","edit","cancel","reorder","promote_to_steer"]},
            "queuedRunId":string,"targetRunId":string,"beforeRunId":{"type":["string","null"]},
            "text":string,"cursor":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100}}),
        &["action"],
    );
    add(
        "t3_thread_read",
        "Read messages or activity in this thread or a thread you started. Use beforePosition=earlierPosition for older items, or afterPosition=-1 then nextPosition going forward. Continue cut-off text with itemId and textOffset=nextTextOffset. Activity identifies live Claude workflow coordinators. Use turn alone for a saved turn from this conversation. A limit of zero returns status only. For a linked peer pass environmentId and a visible threadId. Saved turns and zero limits are local only.",
        json!({"threadId":string,"environmentId":read_environment(),"limit":{"type":"integer","minimum":0,"maximum":100},
             "view":{"enum":["messages","activity"]},"itemId":string,"runLimit":{"type":"integer","minimum":0,"maximum":50},
             "beforePosition":{"type":"integer","minimum":0},"afterPosition":{"type":"integer","minimum":-1},
             "maxCharsPerItem":{"type":"integer","minimum":1,"maximum":20000},
             "turn":{"type":"integer","minimum":1},"textOffset":{"type":"integer","minimum":0}}),
        &["threadId"],
    );
    add(
        "t3_thread_send",
        "Follow up with a task or thread you launched. Auto starts an idle thread, steers live Codex or queues. Queue waits for a new turn. Steer joins live Codex or interrupts and restarts Claude. Restart requires an active turn. Reuse clientRequestId only for an exact retry.",
        json!({"threadId":string,"environmentId":{"const":"local"},"message":string,"mode":{"enum":["auto","queue","steer","restart","async","wait"]},"clientRequestId":request_id}),
        &["threadId", "message"],
    );
    let file_fields = json!({
        "type":{"type":"string","enum":["image","file"]},
        "name":{"type":"string","minLength":1,"maxLength":255},
        "mimeType":{"type":"string","minLength":1,"maxLength":100},
        "sizeBytes":{"type":"integer","minimum":1,"maximum":31457280}
    });
    add(
        "t3_attachment_prepare_upload",
        "Prepare a single upload. POST exactly sizeBytes to the one-use uploadUrl, then send with the returned attachmentId. Images must be PNG or JPEG up to 3,700,000 bytes. Use type file for documents.",
        json!({"upload":{"type":"object","additionalProperties":false,"properties":file_fields,"required":["name","mimeType","sizeBytes"]}}),
        &["upload"],
    );
    add(
        "t3_attachment_discard",
        "Discard your pending attachment without sending it.",
        json!({"attachmentId":string}),
        &["attachmentId"],
    );
    let mut uploaded = file_fields;
    uploaded["id"] = string.clone();
    add(
        "t3_thread_send_attachments",
        "Send uploaded files to a thread you control. Use attachmentId as id and repeat the upload metadata. The total limit is 30 MiB. Use the same clientRequestId and attachments for an exact retry.",
        json!({"threadId":string,"clientRequestId":request_id,"message":{"type":"string","maxLength":120000},
            "attachments":{"type":"array","minItems":1,"maxItems":8,"items":{
                "type":"object","additionalProperties":false,"properties":uploaded,"required":["type","id","name","mimeType","sizeBytes"]
            }}
        }),
        &["threadId", "attachments"],
    );
    add(
        "t3_submit_output",
        "Submit the JSON result requested for your own run. Pass JSON text matching the requested schema. If validation fails, correct the result and submit it again.",
        json!({"json":{"type":"string","minLength":1,"maxLength":200000}}),
        &["json"],
    );
    add(
        "t3_thread_wait",
        "Wait up to 45 seconds for a task or thread you launched to finish or need input. A send receipt's runId selects that run, including a queued message. With untilDelegatedWorkSettled, also wait for delegates, background work and follow-up turns. resultRun identifies the final answer. For a launch with outputSchema, use untilOutput to wait for the submitted result, even on a later turn.",
        json!({"threadId":string,"environmentId":{"const":"local"},"runId":string,"timeoutMs":timeout,
               "untilDelegatedWorkSettled":{"type":"boolean"},"untilOutput":{"type":"boolean"}}),
        &["threadId"],
    );
    add(
        "t3_background_wait",
        "Keep this thread working for running Claude background shells or monitors. Set needsUserAction when only the user can unblock one. Set waiting to false to clear. Excludes subagents and workflows.",
        json!({"taskIds":{"type":"array","items":{"type":"string","minLength":1},"minItems":1,"maxItems":20},
               "waiting":{"type":"boolean"},"needsUserAction":{"type":"boolean"}}),
        &["taskIds"],
    );
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let path = json!({"type":"string","description":"Absolute .html path inside the current checkout. No symlinks."});
        let html = json!({"type":"string","minLength":1,"maxLength":512000});
        add(
            "html_preview",
            "Check a self-contained HTML visual. Supply html or path. Returns a PNG and measured layout. Scripts, local URLs and network requests are disabled. Embed assets as data URLs.",
            json!({
                "path":path,"html":html,
                "width":{"type":"integer","minimum":240,"maximum":1600,"default":728},
                "appearance":{"type":"string","enum":["light","dark"]}
            }),
            &[],
        );
        add(
            "html_render",
            "Save a finished HTML visual in this thread’s Visuals panel. Supply html or path, a title and the frame height from html_preview. Use self-contained CSS, inline SVG and data images. Scripts start disabled. Only the user can run embedded scripts offline. Network requests stay blocked.",
            json!({
                "path":path,"html":html,
                "title":{"type":"string","minLength":1,"maxLength":200},
                "height":{"type":"integer","minimum":80,"maximum":2000}
            }),
            &["title", "height"],
        );
        add(
            "preview_open",
            "Ask the user to open an HTTP(S) page in the desktop browser. They must share the tab before it can be controlled.",
            json!({"url":string,"reuseExistingTab":{"type":"boolean"}}),
            &["url"],
        );
        let tab = json!({"type":"string","format":"uuid"});
        add(
            "t3_preview_list",
            "List this thread's desktop preview tabs. Only the shared tab includes page details.",
            json!({"cursor":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":50}}),
            &[],
        );
        #[cfg(target_os = "macos")]
        add(
            "t3_preview_close",
            "Ask the user to close the shared tab in this thread.",
            json!({"tabId":tab}),
            &["tabId"],
        );
        for (name, description) in [
            (
                "preview_status",
                "Check whether the user has shared this thread's browser tab.",
            ),
            ("preview_list", "List tabs available to this thread."),
            (
                "preview_snapshot",
                if cfg!(target_os = "linux") {
                    "Read visible text and labels on the shared page without field values."
                } else {
                    "Read the shared page and its control references."
                },
            ),
            (
                "preview_screenshot",
                "Capture the visible page in the shared tab.",
            ),
        ] {
            add(name, description, json!({"tabId":tab}), &[]);
        }
        #[cfg(target_os = "macos")]
        {
            for (name, description) in [
                ("preview_back", "Navigate back in the shared tab's history."),
                (
                    "preview_forward",
                    "Navigate forward in the shared tab's history.",
                ),
                ("preview_reload", "Reload the shared page."),
                (
                    "preview_recording_start",
                    "Ask the user to record the shared tab.",
                ),
                (
                    "preview_recording_stop",
                    "Stop the recording. The user chooses whether to save it.",
                ),
            ] {
                add(name, description, json!({"tabId":tab}), &[]);
            }
            add(
                "preview_dialog",
                "Respond to a pending dialog in the shared tab. Use the dialogId from preview_status. The user reviews acceptance and any proposed prompt text.",
                json!({"tabId":tab,"dialogId":tab,"accept":{"type":"boolean"},"promptText":{"type":"string","maxLength":8192}}),
                &["tabId", "dialogId", "accept"],
            );
            add(
                "preview_close",
                "Ask the user to close this shared tab.",
                json!({"tabId":tab}),
                &["tabId"],
            );
            add(
                "preview_navigate",
                "Open an address in the shared tab. Changing site ends access.",
                json!({"url":string,"tabId":tab}),
                &["url"],
            );
            add(
                "preview_click",
                "Click a control from the latest snapshot.",
                json!({"ref":string,"tabId":tab}),
                &["ref"],
            );
            add(
                "preview_fill",
                "Set a text field by its snapshot reference.",
                json!({"ref":string,"text":{"type":"string"},"tabId":tab}),
                &["ref", "text"],
            );
            add(
                "preview_set_appearance",
                "Choose a color scheme for the shared page.",
                json!({"tabId":tab,"colorScheme":{"type":"string","enum":["light","dark","system"]}}),
                &["colorScheme"],
            );
        }
        let size = json!({"type":"integer","minimum":240,"maximum":4096});
        add(
            "preview_resize",
            "Use the full tab, a freeform width and height, or an oriented device preset.",
            json!({"tabId":tab,"mode":{"type":"string","enum":["fill","freeform","preset"]},
                "width":size,"height":size,"preset":{"type":"string","enum":["phone","tablet"]},
                "orientation":{"type":"string","enum":["portrait","landscape"]}}),
            &["mode"],
        );
        let delta = json!({"type":"integer","minimum":-32768,"maximum":32767});
        #[cfg(target_os = "linux")]
        add(
            "preview_act",
            "Scroll the shared page by a nonzero horizontal or vertical distance in pixels.",
            json!({"tabId":tab,"action":{"type":"string","enum":["scroll"]},
                "deltaX":delta,"deltaY":delta}),
            &["action"],
        );
        #[cfg(target_os = "macos")]
        {
            let coordinate = json!({"type":"integer","minimum":0,"maximum":65535});
            add(
                "preview_act",
                "Interact with the shared page. Use a locator from preview_snapshot (aria-ref=…) or page coordinates in pixels. Drag takes source and target locators.",
                json!({"tabId":tab,"action":{"type":"string","enum":["click","type","hover","select","scroll","press","drag"]},
                    "locator":string,"source":string,"target":string,"text":{"type":"string","maxLength":8192},
                    "clear":{"type":"boolean"},"key":{"type":"string","enum":["Enter","Escape","Tab","Space","ArrowDown","ArrowUp","ArrowLeft","ArrowRight","Home","End","Backspace","Delete"]},
                    "modifiers":{"type":"array","items":{"enum":["Shift"]},"maxItems":1},
                    "values":{"type":"array","items":{"type":"string","maxLength":512},"minItems":1,"maxItems":64},
                    "x":coordinate, "y":coordinate, "deltaX":delta,"deltaY":delta
                }),
                &["action"],
            );
            add(
                "preview_evaluate",
                "Only for requested browser work. Propose one JavaScript expression on a shared loopback development tab. It runs in an isolated world and can change the page. If awaitingUser is true, wait for approval and repeat the identical request once. Result limit is 64 KB.",
                json!({"tabId":tab,"expression":{"type":"string","minLength":1,"maxLength":64000},"awaitPromise":{"type":"boolean","default":true}}),
                &["tabId", "expression"],
            );
            add(
                "preview_wait_for",
                "Wait for page text, a URL fragment or a snapshot locator, up to nine seconds.",
                json!({"tabId":tab,"text":string,"urlIncludes":string,"locator":string,
                "timeoutMs":{"type":"integer","minimum":1,"maximum":9000}}),
                &[],
            );
        }
    }
    list.push(globe_engine::engine::cli::environment::preferences_tool());
    list.extend(globe_engine::engine::cli::mcp_servers::tools());
    list.extend(forge::tools());
    list.extend(guides::tools());
    list.extend(issues::tools());
    list.extend(links::tools());
    list.extend(projects::tools());
    list.push(project_clone::tool());
    list.push(project_create::tool());
    list.extend(devices::tools());
    list.extend(theme::tools());
    list.extend(widgets::tools());
    list.extend(schedules::tools());
    list.extend(workflows::tools());
    list.push(questions::tool());
    list.extend(controls::tools());
    list.push(search::tool());
    list.push(discovery::tool());
    list
}

fn handoff_paths() -> serde_json::Value {
    json!({"type":"array","minItems":1,"maxItems":12,"uniqueItems":true,
        "items":{"type":"string","minLength":1,"maxLength":256}})
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn linux_advertises_only_browser_actions_the_companion_can_perform() {
    let tools = tools();
    let mut previews = std::collections::BTreeMap::new();
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        if name.starts_with("preview_")
            || name.starts_with("t3_preview_")
            || name.starts_with("html_")
        {
            previews.insert(name, tool);
        }
    }
    assert_eq!(
        previews.keys().copied().collect::<Vec<_>>(),
        [
            "html_preview",
            "html_render",
            "preview_act",
            "preview_list",
            "preview_open",
            "preview_resize",
            "preview_screenshot",
            "preview_snapshot",
            "preview_status",
            "t3_preview_list",
        ]
    );
    let fields = &previews["preview_act"]["inputSchema"]["properties"];
    assert_eq!(fields["action"]["enum"], json!(["scroll"]));
    assert!(fields.get("text").is_none() && fields.get("locator").is_none());
    assert!(
        previews["html_render"]["inputSchema"]["properties"]
            .get("interactive")
            .is_none()
    );
}

#[test]
fn only_the_desktop_can_opt_in_to_running_a_visual_script() {
    for (name, mut fields) in [
        (
            "html_render",
            json!({"title":"Chart","height":300,"html":"<p>Chart</p>"}),
        ),
        ("html_preview", json!({"width":390,"html":"<p>Chart</p>"})),
    ] {
        assert!(super::invocation(name, fields.clone()).is_some());
        fields["interactive"] = true.into();
        assert!(super::invocation(name, fields).is_none());
    }
}
