use super::{DENIED, INVALID, MISSING, Reply, error, read::redact, threads, wait};
use crate::{Shared, ids, management, operations, projection};
use globe_core::thread_group::ThreadGroup;
use globe_engine::{
    accounts::Provider,
    engine::{Rejection, Space, ThreadHandle, cli::widgets::OutsideChange},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Change {
    Launch,
    Send,
    PrepareUpload,
    DiscardUpload,
    SendAttachments,
    Interrupt,
    ForceStop,
    Configure,
    Rename,
    Organize,
    Group,
    SetWidget,
    DeleteWidget,
    Question,
}

#[derive(Default)]
pub(crate) struct Session {
    pub(crate) import_from: Option<String>,
    pub(crate) receive_patches: bool,
    pub(crate) interactive_widgets: bool,
    pub(crate) context_transfers: bool,
    pub(crate) context_merge: bool,
    pub(crate) workflow_author: Option<Uuid>,
    pub(crate) workflow_drafts: std::sync::Arc<globe_engine::engine::cli::workflows::ProjectDrafts>,
    requests: Mutex<HashMap<(Change, String), Receipt>>,
    pub(super) output_grant: std::sync::OnceLock<Uuid>,
    draft_owner: std::sync::OnceLock<String>,
}

struct Receipt {
    digest: [u8; 32],
    proposed: String,
    delivery: Delivery,
}

enum Delivery {
    Pending(async_channel::Receiver<()>),
    Complete(Reply),
}

impl Shared {
    pub(crate) fn outside_draft_owner(
        &self,
        thread: &globe_engine::thread::Thread,
        space: &Space,
    ) -> Option<&str> {
        let owner = self.gateway.draft_owner.get()?;
        (self.access.operate && thread.owns_supervised_draft(space, owner)).then_some(owner)
    }
}

impl Session {
    pub(crate) fn draft_owner(&self) -> Option<&str> {
        self.draft_owner.get().map(String::as_str)
    }

    pub(crate) fn owner(&self) -> &str {
        self.draft_owner
            .get_or_init(|| format!("mcp:{}", Uuid::new_v4()))
    }

    pub(crate) fn interactive_widget_owner(&self) -> Option<&str> {
        self.interactive_widgets.then(|| self.owner())
    }

    fn requests(&self) -> MutexGuard<'_, HashMap<(Change, String), Receipt>> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn launched(&self, key: &str) -> Option<String> {
        self.requests()
            .get(&(Change::Launch, key.to_owned()))
            .map(|receipt| receipt.proposed.clone())
    }
}

pub(super) async fn apply(
    shared: &Shared,
    space: &Space,
    change: Change,
    mut args: Value,
) -> Reply {
    if !shared.access.operate || shared.project != space.id() {
        return Err(DENIED);
    }
    if change == Change::DiscardUpload {
        return shared
            .discard_upload(space, args["attachmentId"].as_str().ok_or(INVALID)?)
            .map_err(error);
    }
    if matches!(change, Change::PrepareUpload | Change::SendAttachments) {
        let grant = shared.attachment_grant().ok_or(DENIED)?;
        let id = args["threadId"].as_str().ok_or(INVALID)?.to_owned();
        let (project, _) = projection::open(shared, &id).await.map_err(error)?;
        if project != *space {
            return Err(DENIED);
        }
        if change == Change::PrepareUpload {
            return shared
                .prepare_upload(space, &id, args["upload"].take())
                .map_err(error);
        }
        if !grant.permits_target(shared, space, &id) {
            return Err(DENIED);
        }
        let outcome = once(shared, space, change, args).await?;
        if !grant.permits_target(shared, space, &id) {
            return Err(DENIED);
        }
        return Ok(outcome);
    }
    if !matches!(change, Change::SetWidget | Change::DeleteWidget) {
        return once(shared, space, change, args).await;
    }
    // Recheck even when a retry waited for another request to save the widget.
    let id = args["threadId"].as_str().ok_or(INVALID)?;
    let (project, owner) = projection::open(shared, id).await.map_err(error)?;
    let grant = shared.grant.as_ref().ok_or(DENIED)?;
    let permitted = || {
        grant.live()
            && owner.permits_outside_widget(space, grant.session.interactive_widget_owner())
    };
    if project != *space || !permitted() {
        return Err(DENIED);
    }
    let result = once(shared, space, change, args).await?;
    if shared.space().as_ref() != Some(space) || !permitted() {
        return Err(DENIED);
    }
    Ok(result)
}

async fn once(shared: &Shared, space: &Space, change: Change, mut args: Value) -> Reply {
    let proposed = Uuid::new_v4().to_string();
    let Some(key) = args["clientRequestId"]
        .as_str()
        .map(|s| (change, s.to_owned()))
    else {
        return dispatch(shared, space, change, &args, &proposed).await;
    };
    args.sort_all_objects();
    let digest: [u8; 32] = Sha256::digest(serde_json::to_vec(&args).map_err(|_| INVALID)?).into();
    let (finished, pending) = async_channel::bounded(1);
    let retry = {
        let mut requests = shared.gateway.requests();
        if let Some(receipt) = requests.get(&key) {
            if receipt.digest != digest {
                return Err("This clientRequestId already names a different request.");
            }
            match &receipt.delivery {
                Delivery::Complete(result) => return result.clone(),
                Delivery::Pending(receiver) => Some(receiver.clone()),
            }
        } else {
            // Eviction during a grant could send a second prompt. Keep only compact outcomes.
            if requests.len() >= 1024 {
                return Err("This grant has reached its request limit.");
            }
            requests.insert(
                key.clone(),
                Receipt {
                    digest,
                    proposed: proposed.clone(),
                    delivery: Delivery::Pending(pending),
                },
            );
            None
        }
    };
    if let Some(receiver) = retry {
        // The sole sender closes on completion or cancellation. In the latter
        // case leave the receipt pending so a lost HTTP response can't duplicate a turn.
        let _ = receiver.recv().await;
        return match &shared.gateway.requests().get(&key).ok_or(MISSING)?.delivery {
            Delivery::Complete(result) => result.clone(),
            Delivery::Pending(_) => {
                Err("Delivery is pending or uncertain. Check the thread before retrying.")
            }
        };
    }
    let result = dispatch(shared, space, change, &args, &proposed).await;
    if let Some(receipt) = shared.gateway.requests().get_mut(&key) {
        receipt.delivery = Delivery::Complete(result.clone());
    }
    drop(finished);
    result
}

async fn dispatch(
    shared: &Shared,
    space: &Space,
    change: Change,
    args: &Value,
    proposed: &str,
) -> Reply {
    let command = format!("mcp:{}", Uuid::new_v4());
    if change == Change::Launch {
        return launch(shared, space, args, proposed, &command).await;
    }
    let id = args["threadId"].as_str().ok_or(INVALID)?;
    let handle = shared.engine.thread(id).ok_or(MISSING)?;
    let shell = threads::shell(shared, space, &handle).ok_or(MISSING)?;
    if handle.read_open(|thread| threads::visible(shared, thread, space) && thread.supervised())
        != Some(true)
    {
        return Err(DENIED);
    }
    let mut payload = json!({"commandId":command,"threadId":id});
    match change {
        Change::Launch | Change::PrepareUpload | Change::DiscardUpload => unreachable!(),
        Change::SetWidget | Change::DeleteWidget => {
            let expected = args["expectedUpdatedAt"].as_str().map(str::to_owned);
            let action = if change == Change::SetWidget {
                let mut input = json!({"title":args["title"],"elements":args["elements"]});
                if let Some(id) = args.get("id") {
                    input["id"] = id.clone();
                }
                OutsideChange::Set {
                    input,
                    expected_updated_at: expected,
                }
            } else {
                OutsideChange::Delete {
                    id: args["id"].as_str().ok_or(INVALID)?.to_owned(),
                    expected_updated_at: expected.ok_or(INVALID)?,
                }
            };
            let target = space.clone();
            let grant = shared.grant.clone().ok_or(DENIED)?;
            shared
                .reads
                .perform(move |stop| {
                    handle
                        .change_supervised_widget(
                            &target,
                            action,
                            grant.session.interactive_widget_owner(),
                            || !stop.stopped() && grant.live(),
                        )
                        .map_err(operations::rejection)
                })
                .await
                .map_err(|fault| match fault {
                    crate::Fault::Stale => {
                        "The widget changed. Call t3_widget_list before trying again."
                    }
                    other => error(other),
                })
        }
        Change::Send | Change::SendAttachments => {
            send(shared, space, &handle, &shell, args, payload).await
        }
        Change::Interrupt => {
            let wanted = args["runId"].as_str();
            let active = shell["activeRunId"].as_str();
            if let Some(run) = wanted
                && Some(run) != active
            {
                let state = wait::status(shared, space, &handle, run)?;
                if matches!(
                    state["status"].as_str(),
                    Some("completed" | "interrupted" | "failed")
                ) {
                    return Ok(state);
                }
                if state["runId"].as_str() != active {
                    return Err("That run is not the current active run.");
                }
            }
            let Some(run) = active else {
                return Ok(json!({"threadId":id,"runId":null,"status":"no_active_run"}));
            };
            payload["type"] = json!("run.interrupt");
            payload["runId"] = json!(run);
            payload["holdQueue"] = json!(true);
            operations::dispatch(shared, space, payload)
                .await
                .map_err(error)?;
            Ok(json!({"threadId":id,"runId":run,"status":"interrupt_requested"}))
        }
        Change::ForceStop => {
            let wanted = args["runId"].as_str().ok_or(INVALID)?;
            let target = wait::status(shared, space, &handle, wanted)?;
            let run = target["runId"].as_str().ok_or(MISSING)?.to_owned();
            let space = space.clone();
            shared
                .reads
                .perform(move |_| Ok(handle.force_stop_supervised(&space, &run)))
                .await
                .map_err(error)?
                .map_err(|reason| match reason {
                    Rejection::SettingsChanged => DENIED,
                    Rejection::TurnEnded => "That run is no longer the latest started run.",
                    Rejection::Invalid(why) => why,
                    other => error(operations::rejection(other)),
                })?;
            Ok(json!({"outcome":"released","sharedWithThreadIds":[]}))
        }
        Change::Configure => {
            let selection = &args["modelSelection"];
            if !matches!(
                selection["instanceId"].as_str(),
                Some("codex" | "claudeAgent")
            ) {
                return Err(INVALID);
            }
            let model = ids::selection(
                &shared.engine.models(),
                selection,
                &shared.environment,
                &space.root,
            )
            .map_err(error)?;
            handle
                .set_supervised_model(space, model)
                .map_err(|e| error(operations::rejection(e)))?;
            threads::configuration(shared, space, id)
        }
        Change::Rename => {
            payload["type"] = json!("thread.metadata.update");
            payload["title"] = args["title"].clone();
            operations::dispatch(shared, space, payload)
                .await
                .map_err(error)?;
            let updated = projection::shell(&handle, space).ok_or(MISSING)?;
            Ok(json!({"threadId":id,"action":"rename","commandId":command,
                "sequence":shared.next(),"title":updated["title"],"titleRegeneration":null,
                "linkedPullRequest":null,"updatedAt":updated["updatedAt"]}))
        }
        Change::Organize => {
            payload["type"] = match args["action"].as_str() {
                Some("pin") => json!("thread.pin"),
                Some("unpin") => json!("thread.unpin"),
                _ => return Err(INVALID),
            };
            operations::dispatch(shared, space, payload)
                .await
                .map_err(error)?;
            Ok(json!({"sequence":shared.next()}))
        }
        Change::Group => {
            if !management::valid_id(id) {
                return Err(INVALID);
            }
            let group = match (args["action"].as_str(), args.get("group")) {
                (Some("group"), Some(value)) => {
                    let group: ThreadGroup =
                        serde_json::from_value(value.clone()).map_err(|_| INVALID)?;
                    group.validate().map_err(|_| INVALID)?;
                    Some(group)
                }
                (Some("ungroup"), None) => None,
                _ => return Err(INVALID),
            };
            let mut applied = handle
                .set_supervised_group(space, group)
                .map_err(|reason| match reason {
                    Rejection::SettingsChanged => DENIED,
                    Rejection::Failed(_) => {
                        "Use ungroup before moving this thread to another group."
                    }
                    other => error(operations::rejection(other)),
                })?;
            if let Some(group) = &mut applied {
                group.name = redact(&group.name).into_owned();
            }
            Ok(json!({"threadId":id,"group":applied,"commandId":command,
                "sequence":shared.next()}))
        }
        Change::Question => question(shared, space, id, args, payload).await,
    }
}

async fn launch(
    shared: &Shared,
    space: &Space,
    args: &Value,
    proposed: &str,
    command: &str,
) -> Reply {
    let title = args["title"].as_str().ok_or(INVALID)?.trim();
    let mut payload = json!({
        "commandId":command, "projectId":shared.project, "threadId":proposed, "title":title,
        "runtimeMode":"approval-required",
        "interactionMode":args["interactionMode"].as_str().unwrap_or("default"),
        "workspaceStrategy":args.get("workspaceStrategy").cloned().unwrap_or_else(|| json!({"type":"root"}))
    });
    if let Some(selection) = args.get("modelSelection") {
        if !matches!(
            selection["instanceId"].as_str(),
            Some("claudeAgent" | "codex")
        ) {
            return Err(DENIED);
        }
        payload["modelSelection"] = selection.clone();
    } else if space.model.backend.is_some() || space.model.provider == Provider::Acp {
        return Err(DENIED);
    }
    let source = if let Some(message) = args.get("message") {
        payload["initialMessage"] =
            json!({"messageId":format!("mcp:{}",Uuid::new_v4()),"text":message,"attachments":[]});
        let output = args
            .get("outputSchema")
            .map(|schema| {
                let grant = *shared.gateway.output_grant.get_or_init(Uuid::new_v4);
                globe_engine::history::LaunchOutput::for_outside_grant(schema.clone(), grant)
                    .map_err(|_| INVALID)
            })
            .transpose()?;
        operations::LaunchSource::OutsidePrompt(output)
    } else {
        operations::LaunchSource::OutsideIdle(shared.gateway.owner().to_owned())
    };
    let id = operations::launch_with(shared, space, payload, source)
        .await
        .map_err(error)?;
    let handle = shared.engine.thread(&id).ok_or(MISSING)?;
    let shell = threads::shell(shared, space, &handle).ok_or(MISSING)?;
    let run = args.get("message").map(|_| ids::run(&id, 0));
    let status = run
        .as_deref()
        .map(|run| wait::status(shared, space, &handle, run))
        .transpose()?;
    Ok(
        json!({"threadId":id,"projectId":shared.project,"modelSelection":shell["modelSelection"],
        "runId":run,"status":status.as_ref().map(|state| &state["status"]),"link":threads::link(shared,&id,title)}),
    )
}

async fn send(
    shared: &Shared,
    space: &Space,
    handle: &ThreadHandle,
    shell: &Value,
    args: &Value,
    mut payload: Value,
) -> Reply {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "lowercase")]
    enum Sent {
        Started,
        Queued,
        Steered,
        Restarted,
    }
    let message = format!("mcp:{}", Uuid::new_v4());
    let active = shell["activeRunId"].as_str();
    let mode = args["mode"].as_str().unwrap_or("auto");
    let delivery = match (active, mode) {
        (None, "restart") => return Err("There is no active turn to restart."),
        (None, _) => Sent::Started,
        (Some(_), "queue") => Sent::Queued,
        (Some(_), "restart") => Sent::Restarted,
        (Some(_), _) => handle
            .read_open(|thread| {
                let provider = thread.active_choice().provider;
                if provider == Provider::Codex
                    && thread.queue().live_turn().is_some()
                    && thread.record().session.requests().is_empty()
                {
                    Ok(Sent::Steered)
                } else if mode == "auto" {
                    Ok(Sent::Queued)
                } else if provider == Provider::Claude {
                    Ok(Sent::Restarted)
                } else {
                    Err("This turn cannot be steered. Queue the message instead.")
                }
            })
            .ok_or(MISSING)??,
    };
    payload["type"] = json!("message.dispatch");
    payload["messageId"] = json!(message);
    payload["text"] = json!(args["message"].as_str().unwrap_or_default());
    payload["attachments"] = args
        .get("attachments")
        .cloned()
        .unwrap_or_else(|| json!([]));
    payload["createdBy"] = json!("user");
    payload["creationSource"] = json!("web");
    payload["dispatchMode"] = match delivery {
        Sent::Queued => json!({"type":"queue_after_active"}),
        Sent::Steered => json!({"type":"steer_active","targetRunId":active}),
        Sent::Restarted => json!({"type":"restart_active","targetRunId":active}),
        Sent::Started => json!({"type":"start_immediately"}),
    };
    operations::dispatch(shared, space, payload)
        .await
        .map_err(error)?;
    let id = handle.id();
    let queued = matches!(delivery, Sent::Queued | Sent::Restarted);
    let run = if queued {
        wait::queued_id(id, &message)
    } else {
        threads::accepted_run(handle, space, &message)
            .ok_or("Message accepted. Read the thread to check its run.")?
    };
    let status = if queued {
        json!("queued")
    } else {
        wait::status(shared, space, handle, &run)?["status"].take()
    };
    if args.get("attachments").is_some() {
        return Ok(json!({"threadId":id,"messageId":message,"runId":run,"status":status}));
    }
    let mut result = json!({"threadId":id,"messageId":message,"runId":run,"status":status,
        "delivery":delivery,"link":threads::link(shared,id,shell["title"].as_str().ok_or(MISSING)?)});
    if matches!(delivery, Sent::Steered) {
        result["read"] = json!(true);
    }
    Ok(result)
}

async fn question(
    shared: &Shared,
    space: &Space,
    id: &str,
    args: &Value,
    mut payload: Value,
) -> Reply {
    let requests =
        projection::queries::projection(shared, id, &json!({"fields":["runtimeRequests"]}))
            .await
            .map_err(error)?;
    let ids: Vec<_> = requests["runtimeRequests"]
        .as_array()
        .ok_or(MISSING)?
        .iter()
        .filter(|r| r["kind"] == "user_input" && r["status"] == "pending")
        .map(|r| &r["id"])
        .collect();
    if args["action"] == "list" {
        return Ok(json!({"requestIds":ids}));
    }
    let request = args.get("requestId").ok_or(INVALID)?;
    if !ids.contains(&request) {
        return Err(MISSING);
    }
    if args["action"] == "read" {
        let item = format!("{}:item", request.as_str().ok_or(INVALID)?);
        let result = projection::queries::item(shared, id, &json!({"itemId":item}))
            .await
            .map_err(error)?;
        if result["item"]["type"] != "user_input_request" {
            return Err(MISSING);
        }
        return Ok(json!({"requestId":request,"questions":result["item"]["questions"]}));
    }
    if args["action"] != "respond" || !args["answers"].is_object() {
        return Err(INVALID);
    }
    payload["type"] = json!("runtime-request.respond");
    payload["requestId"] = request.clone();
    payload["answers"] = args["answers"].clone();
    operations::dispatch(shared, space, payload)
        .await
        .map_err(error)?;
    Ok(json!({"sequence":shared.next()}))
}
