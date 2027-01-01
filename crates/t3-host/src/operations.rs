//! Direct T3 mutations run with the host's provider configuration.
//! A client cannot change a thread's existing settings.
pub(crate) mod copy;
pub(crate) mod queue;
mod requests;
#[cfg(test)]
mod tests;

use crate::{Fault, Shared, ids, projection, vcs};
use globe_core::{runtime::InteractionMode, thread_group::ThreadGroup};
use globe_engine::{
    engine::{
        Accepted, Engine, ImageReceipt, LaunchGrants, Pending, Rejection, Space, SupervisedAction,
        SupervisedId, SupervisedImage, SupervisedLaunch,
    },
    history::{Record, WorkspaceChoice},
    models::Catalog,
    thread::{AnswerBatch, AnswerTarget, StagedAnswer, Thread},
};
pub(crate) use requests::{actionable, can_accept, direct_request, running};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Launch {
    command_id: String,
    thread_id: Option<String>,
    project_id: String,
    title: String,
    // The composer supplies a usable title even if title generation is disabled.
    #[serde(rename = "generateTitle")]
    _generate_title: Option<bool>,
    model_selection: Option<Value>,
    runtime_mode: String,
    interaction_mode: InteractionMode,
    workspace_strategy: Workspace,
    #[serde(rename = "creationSource", default)]
    _source: Source,
    group: Option<ThreadGroup>,
    initial_message: Option<Message>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Source {
    #[default]
    Web,
    Mobile,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Workspace {
    Root {
        branch: Option<String>,
    },
    Worktree {
        #[serde(rename = "baseRef")]
        base: Option<String>,
        #[serde(rename = "startFromOrigin", default)]
        from_origin: bool,
    },
}

impl Workspace {
    async fn select(
        self,
        shared: &Shared,
        space: &Space,
    ) -> Result<(WorkspaceChoice, Option<String>), Fault> {
        use WorkspaceChoice::{NewWorktree, Project};
        let (workspace, name) = match self {
            Self::Root { branch } => (Project, branch),
            Self::Worktree {
                from_origin: true, ..
            } => return Err(Fault::Unsupported),
            Self::Worktree {
                from_origin: false,
                base,
            } => (NewWorktree, base.filter(|name| name != "HEAD")),
        };
        let Some(name) = name else {
            return Ok((workspace, None));
        };
        if !shared.access.read_files() {
            return Err(Fault::Unsupported);
        }
        if name.is_empty()
            || name.len() > 1024
            || name.starts_with('-')
            || name.chars().any(char::is_control)
        {
            return Err(Fault::Invalid);
        }
        // A root request may name the current checkout, never switch it. A
        // worktree base must match a local branch exactly, not a rev expression.
        let request =
            serde_json::json!({"cwd":space.root,"refKind":"local","query":name,"limit":200});
        let refs = vcs::query(shared, vcs::Method::ListRefs, request).await?;
        let valid = refs["refs"].as_array().is_some_and(|refs| {
            refs.iter().any(|entry| {
                entry["name"] == name
                    && entry["isRemote"] == false
                    && (workspace == NewWorktree || entry["current"] == true)
            })
        });
        if !valid {
            return Err(Fault::Stale);
        }
        Ok((workspace, (workspace == NewWorktree).then_some(name)))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Message {
    message_id: Option<String>,
    text: String,
    attachments: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Mode {
    StartImmediately {},
    QueueAfterActive {},
    SteerActive {
        target_run_id: Option<String>,
    },
    RestartActive {
        target_run_id: Option<String>,
    },
    #[serde(other)]
    Unsupported,
}

impl Mode {
    fn resolve(
        &mut self,
        intent: Option<&str>,
        explicit_queue: Option<bool>,
    ) -> Result<Accepted, Fault> {
        match self {
            Self::QueueAfterActive {} if !matches!(intent, None | Some("auto")) => {
                Err(Fault::Unsupported)
            }
            Self::QueueAfterActive {} if explicit_queue != Some(false) => Ok(Accepted::Queued),
            Self::Unsupported => Err(Fault::Unsupported),
            _ if explicit_queue.is_some() => Err(Fault::Invalid),
            Self::StartImmediately {} => match intent {
                None | Some("auto") => Ok(Accepted::Started),
                Some("steer") => {
                    *self = Self::SteerActive {
                        target_run_id: None,
                    };
                    Ok(Accepted::Started)
                }
                Some("restart") => {
                    *self = Self::RestartActive {
                        target_run_id: None,
                    };
                    Ok(Accepted::Queued)
                }
                _ => Err(Fault::Unsupported),
            },
            Self::SteerActive {
                target_run_id: Some(run),
            } if matches!(intent, None | Some("steer")) => {
                identity(run)?;
                Ok(Accepted::Started)
            }
            Self::RestartActive {
                target_run_id: Some(run),
            } if matches!(intent, None | Some("restart")) => {
                identity(run)?;
                Ok(Accepted::Queued)
            }
            _ => Err(Fault::Unsupported),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase", deny_unknown_fields)]
enum Dispatch {
    #[serde(rename = "message.dispatch")]
    Send {
        command_id: String,
        thread_id: String,
        message_id: String,
        text: String,
        attachments: Vec<Value>,
        created_by: String,
        #[serde(rename = "creationSource")]
        _source: Source,
        model_selection: Option<Value>,
        dispatch_mode: Mode,
        delivery_intent: Option<String>,
        explicit_queue: Option<bool>,
        #[serde(rename = "titleSeed")]
        _title_seed: Option<String>,
    },
    #[serde(rename = "run.interrupt")]
    Interrupt {
        command_id: String,
        thread_id: String,
        run_id: String,
        hold_queue: Option<bool>,
    },
    #[serde(rename = "runtime-request.respond")]
    Respond {
        command_id: String,
        thread_id: String,
        request_id: String,
        decision: Option<String>,
        feedback: Option<String>,
        answers: Option<HashMap<String, requests::Choice>>,
        attachments_by_question_id: Option<BTreeMap<String, Vec<Value>>>,
    },
}

fn identity(id: &str) -> Result<(), Fault> {
    if id.is_empty() || id.len() > 256 || id.trim() != id || id.chars().any(char::is_control) {
        return Err(Fault::Invalid);
    }
    Ok(())
}

// Only local services can mint these receipts. The MCP gateway calls the
// operations below internally and uses its prefix to recognize its own work.
pub(crate) fn reserved(id: &str) -> bool {
    [
        "mcp:",
        "orbit.launch.",
        "orbit.guest.",
        "orbit.send.",
        "orbit.schedule.",
        "orbit.workflow.",
        "orbit.copy.",
        "orbit.transfer.",
        "orbit.clone.",
        "orbit.issue.",
    ]
    .iter()
    .any(|prefix| id.starts_with(prefix))
}

fn check_prompt(text: &str, attachments: &[Value]) -> Result<(), Fault> {
    let trimmed = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if (trimmed.is_empty() && attachments.is_empty()) || text.contains('\0') {
        return Err(Fault::Invalid);
    }
    if trimmed.starts_with('/') {
        return Err(Fault::Denied);
    }
    if attachments.len() > globe_core::session::attachments::MAX_FILES {
        return Err(Fault::Invalid);
    }
    Ok(())
}

fn fingerprint(payload: &Value) -> Result<[u8; 32], Fault> {
    let fields = payload.as_object().ok_or(Fault::Invalid)?;
    // Optional wire fields may be absent. Explicit nulls cannot silently
    // select a provider default, skip a decision or drop the queue hold.
    if fields.iter().any(|(key, value)| {
        value.is_null()
            && !(payload["type"] == "thread.group.set"
                && matches!(key.as_str(), "group" | "expectedGroup"))
    }) {
        return Err(Fault::Invalid);
    }
    let bytes = serde_json::to_vec(payload).map_err(|_| Fault::Invalid)?;
    Ok(Sha256::digest(bytes).into())
}

pub(crate) struct SentMessage {
    pub id: String,
    pub images: Vec<ImageReceipt>,
}

pub(crate) fn sent_messages(record: &Record) -> HashMap<(usize, Option<usize>), SentMessage> {
    record
        .deliveries
        .iter()
        .filter_map(|delivery| {
            let turn = delivery.turn?;
            let id = SupervisedId::from_delivery(&delivery.id)?;
            Some((
                (turn, delivery.followup),
                SentMessage {
                    id: id.message?,
                    images: id.images,
                },
            ))
        })
        .collect()
}

async fn receipt(pending: Pending) -> Result<Accepted, Fault> {
    pending
        .recv()
        .await
        .map_err(|_| Fault::Unknown)?
        .map_err(rejection)
}

pub(crate) fn rejection(error: Rejection) -> Fault {
    match error {
        Rejection::Busy => Fault::Busy,
        Rejection::NotFound => Fault::Missing,
        Rejection::SettingsChanged | Rejection::RequestClosed | Rejection::TurnEnded => {
            Fault::Stale
        }
        Rejection::Invalid(_) => Fault::Invalid,
        Rejection::CouldNotSave | Rejection::ProviderMissing | Rejection::Failed(_) => {
            Fault::Unavailable
        }
        Rejection::OutcomeUnknown => Fault::Unknown,
    }
}

struct Registration {
    thread: String,
    references: Vec<Value>,
}

fn image_receipts(references: &[Value]) -> Result<Vec<ImageReceipt>, Fault> {
    references
        .iter()
        .map(ImageReceipt::deserialize)
        .collect::<Result<_, _>>()
        .map_err(|_| Fault::Unsupported)
}

async fn deliver(
    shared: &Shared,
    space: &Space,
    id: SupervisedId,
    registration: Option<Registration>,
    grouped: bool,
    submit: impl FnOnce(&Engine, &Space, &SupervisedId, Vec<SupervisedImage>) -> Pending
    + Send
    + 'static,
) -> Result<Accepted, Fault> {
    if !shared.access.operate || shared.project != id.project {
        return Err(Fault::Denied);
    }
    if registration.is_none() && !id.launch {
        if id.message.is_some() {
            check_root(space)?;
        }
        return receipt(submit(&shared.engine, space, &id, Vec::new())).await;
    }
    let engine = shared.engine.clone();
    let uploads = shared.uploads.clone();
    let grant = shared.grant.clone();
    let space = space.clone();
    let pending = shared
        .reads
        .perform(move |stop| {
            check_root(&space)?;
            if stop.stopped() || !engine.spaces().contains(&space) {
                return Err(Fault::Missing);
            }
            let Some(Registration { thread, references }) = registration else {
                return Ok(submit(&engine, &space, &id, Vec::new()));
            };
            identity(&thread)?;
            let message = id.message.as_deref().ok_or(Fault::Invalid)?;
            // An identical request on this connection must not miss both the
            // consumed upload and the pending engine receipt. Never wait for
            // the provider or the archive acknowledgement under this lock.
            let _delivery = uploads.delivery();
            if let Some(previous) = engine.supervised_outcome(&id) {
                return Ok(previous);
            }
            if let Some(grant) = &grant {
                if id.launch
                    || !grant.allows_attachments()
                    || !engine.thread(&thread).is_some_and(|handle| {
                        handle.permits_outside_changes(&space, grant.session.draft_owner())
                    })
                {
                    return Err(Fault::Denied);
                }
            } else if id.launch {
                if grouped && !engine.thread_groups_enabled() {
                    return Err(Fault::Stale);
                }
                if engine.thread(&thread).is_some() {
                    return Err(Fault::Invalid);
                }
            } else {
                let handle = engine.thread(&thread).ok_or(Fault::Missing)?;
                handle
                    .read_open(|current| {
                        if !projection::visible(current, &space) || !current.record().opened() {
                            return Err(Fault::Missing);
                        }
                        if !engine.can_read_direct_queue(current) {
                            return Err(Fault::Stale);
                        }
                        Ok(())
                    })
                    .ok_or(Fault::Missing)??;
            }
            let images = match grant {
                Some(grant) => uploads.take_agent(&grant, &space, &thread, &references)?,
                None => uploads.take(&thread, message, &references, id.launch)?,
            };
            if images.is_empty() || !images.iter().map(|i| &i.receipt).eq(&id.images) {
                return Err(Fault::Invalid);
            }
            if stop.stopped() || !engine.spaces().contains(&space) {
                return Err(Fault::Missing);
            }
            Ok(submit(&engine, &space, &id, images))
        })
        .await?;
    receipt(pending).await
}

#[derive(Clone, Copy)]
pub(crate) enum Attempt {
    Submit,
    Reconcile,
}

pub(crate) enum LaunchSource {
    Paired(Attempt),
    OutsidePrompt(Option<globe_engine::history::LaunchOutput>),
    OutsideIdle(String),
}

#[cfg(test)]
pub(crate) async fn launch(
    shared: &Shared,
    space: &Space,
    payload: Value,
) -> Result<String, Fault> {
    launch_request(shared, space, payload, Attempt::Submit).await
}

pub(crate) async fn launch_request(
    shared: &Shared,
    space: &Space,
    payload: Value,
    attempt: Attempt,
) -> Result<String, Fault> {
    launch_with(shared, space, payload, LaunchSource::Paired(attempt)).await
}

pub(crate) async fn launch_with(
    shared: &Shared,
    space: &Space,
    payload: Value,
    source: LaunchSource,
) -> Result<String, Fault> {
    let engine = &shared.engine;
    let fingerprint = fingerprint(&payload)?;
    if payload["workspaceStrategy"]
        .as_object()
        .is_some_and(|fields| fields.values().any(Value::is_null))
        || payload["initialMessage"]
            .get("messageId")
            .is_some_and(Value::is_null)
        || payload.get("group").is_some_and(|group| {
            !group.is_object() || group.get("icon").is_some_and(|icon| !icon.is_object())
        })
    {
        return Err(Fault::Invalid);
    }
    let input: Launch = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    if input.project_id != space.id() || !engine.spaces().contains(space) {
        return Err(Fault::Missing);
    }
    if !shared.access.operate
        || shared.project != input.project_id
        || input.runtime_mode != "approval-required"
    {
        return Err(Fault::Denied);
    }
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 120 || input.title.chars().any(char::is_control)
    {
        return Err(Fault::Invalid);
    }
    if let Some(group) = &input.group {
        group.validate().map_err(|_| Fault::Invalid)?;
    }
    identity(&input.command_id)?;
    let (message_id, text, attachments) = match input.initial_message {
        Some(message) if !matches!(source, LaunchSource::OutsideIdle(_)) => {
            if let Some(id) = &message.message_id {
                check_message_id(id)?;
            }
            check_prompt(&message.text, &message.attachments)?;
            (message.message_id, message.text, message.attachments)
        }
        None if matches!(source, LaunchSource::OutsideIdle(_)) => (None, String::new(), Vec::new()),
        _ => return Err(Fault::Invalid),
    };
    let id = SupervisedId {
        launched_by: match &source {
            LaunchSource::OutsideIdle(owner) => Some(owner.clone()),
            LaunchSource::OutsidePrompt(_) if shared.gateway.context_transfers => {
                Some(shared.gateway.owner().to_owned())
            }
            LaunchSource::OutsidePrompt(_) => {
                shared.gateway.interactive_widget_owner().map(str::to_owned)
            }
            LaunchSource::Paired(_) => None,
        },
        project: input.project_id,
        command: input.command_id,
        message: message_id,
        fingerprint,
        launch: true,
        images: image_receipts(&attachments)?,
    };
    // The original agent instance or branch may no longer exist. Neither
    // is needed to confirm an exact delivery.
    if let Some(previous) = engine.supervised_outcome(&id) {
        check_root(space)?;
        return launched(receipt(previous).await?);
    }
    if matches!(source, LaunchSource::Paired(Attempt::Reconcile)) {
        return Err(Fault::Unknown);
    }
    let catalog = engine.models();
    // A saved project default may be named before the catalog has loaded.
    // Explicit client selections must still be listed by this host.
    let model = match &input.model_selection {
        Some(selection) => ids::selection(&catalog, selection, &shared.environment, &space.root)?,
        None if matches!(source, LaunchSource::Paired(_)) => return Err(Fault::Invalid),
        None => space.model.clone(),
    };
    if model.provider == globe_engine::accounts::Provider::Acp
        && !catalog.shared_acp_for(&model, input.interaction_mode)
    {
        return Err(Fault::Denied);
    }
    let (workspace, base) = input.workspace_strategy.select(shared, space).await?;
    // A widget grant can also identify a launcher. It confers no right
    // to transfer context. A paired desktop has no outside operator.
    let history_owner = (shared.gateway.context_transfers
        && !matches!(&source, LaunchSource::Paired(_)))
    .then(|| shared.gateway.owner().to_owned());
    let registration = match (input.thread_id.as_ref(), attachments.is_empty()) {
        (_, true) => None,
        (Some(thread), false) if id.message.is_some() => Some(Registration {
            thread: thread.clone(),
            references: attachments,
        }),
        _ => return Err(Fault::Invalid),
    };
    let accepted = deliver(
        shared,
        space,
        id,
        registration,
        input.group.is_some(),
        move |engine, space, id, images| {
            let launch = SupervisedLaunch {
                title: input.title.trim(),
                group: input.group,
                text: &text,
                model,
                interaction: input.interaction_mode,
                workspace,
            };
            let output = match source {
                LaunchSource::OutsideIdle(_) => {
                    return engine.launch_outside_draft(
                        space,
                        id,
                        launch,
                        input.thread_id.as_deref(),
                        base.as_deref(),
                        history_owner.as_deref(),
                    );
                }
                LaunchSource::OutsidePrompt(output) => output,
                LaunchSource::Paired(_) => None,
            };
            engine.launch_supervised_at(
                id,
                launch,
                images,
                input.thread_id.as_deref(),
                base.as_deref(),
                LaunchGrants {
                    history_owner: history_owner.as_deref(),
                    output,
                },
            )
        },
    )
    .await?;
    launched(accepted)
}

fn launched(accepted: Accepted) -> Result<String, Fault> {
    match accepted {
        Accepted::ThreadStarted(thread) => Ok(thread),
        _ => Err(Fault::Unknown),
    }
}

fn check_root(space: &Space) -> Result<(), Fault> {
    if !space.root.is_dir() || space.root.canonicalize().as_ref().ok() != Some(&space.root) {
        return Err(Fault::Missing);
    }
    Ok(())
}

pub(crate) fn check_message_id(id: &str) -> Result<(), Fault> {
    identity(id)?;
    if id.starts_with("orbit:") || matches!(id, "__proto__" | "prototype" | "constructor") {
        return Err(Fault::Invalid);
    }
    Ok(())
}

pub(crate) fn upload_target(
    engine: &Engine,
    space: &Space,
    thread: &str,
    request: &str,
    indices: &[usize],
) -> Result<AnswerTarget, Fault> {
    let handle = engine.thread(thread).ok_or(Fault::Missing)?;
    handle
        .read_open(|current| {
            if !projection::visible(current, space) || !current.record().opened() {
                return Err(Fault::Missing);
            }
            requests::answer_target(current, request, indices).ok_or(Fault::Stale)
        })
        .ok_or(Fault::Missing)?
}

async fn stage_answer(
    shared: &Shared,
    space: &Space,
    thread: &str,
    command: &str,
    request: &str,
    references: &BTreeMap<String, Vec<Value>>,
) -> Result<StagedAnswer, Fault> {
    if !shared.access.operate
        || shared.project != space.id()
        || shared.space().as_ref() != Some(space)
    {
        return Err(Fault::Denied);
    }
    let files = shared
        .uploads
        .take_answer(thread, command, request, references)?;
    let indices = files.iter().map(|f| f.info.question).collect::<Vec<_>>();
    let target = upload_target(&shared.engine, space, thread, request, &indices)?;
    let space = space.clone();
    shared
        .reads
        .perform(move |stop| {
            check_root(&space)?;
            if stop.stopped() {
                return Err(Fault::Unavailable);
            }
            target.stage(&files).map_err(|_| Fault::Unavailable)
        })
        .await
}

pub(crate) async fn dispatch(shared: &Shared, space: &Space, payload: Value) -> Result<(), Fault> {
    dispatch_request(shared, space, payload, Attempt::Submit).await
}

pub(crate) async fn dispatch_request(
    shared: &Shared,
    space: &Space,
    payload: Value,
    attempt: Attempt,
) -> Result<(), Fault> {
    if !shared.access.operate || shared.project != space.id() {
        return Err(Fault::Denied);
    }
    if matches!(attempt, Attempt::Reconcile) && payload["type"] != "message.dispatch" {
        return Err(Fault::Unknown);
    }
    if queue::supports(&payload) {
        return queue::dispatch(shared, space, payload);
    }
    let engine = &shared.engine;
    let fingerprint = fingerprint(&payload)?;
    if crate::management::supports(&payload) {
        return crate::management::dispatch(shared, space, payload);
    }
    let mut input: Dispatch = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    let (command, thread_id, message, expected, images) = match &mut input {
        Dispatch::Send {
            command_id,
            thread_id,
            message_id,
            text,
            attachments,
            created_by,
            dispatch_mode,
            delivery_intent,
            explicit_queue,
            ..
        } => {
            if created_by != "user" {
                return Err(Fault::Denied);
            }
            let expected = dispatch_mode.resolve(delivery_intent.as_deref(), *explicit_queue)?;
            check_message_id(message_id)?;
            check_prompt(text, attachments)?;
            (
                command_id,
                thread_id,
                Some(message_id.clone()),
                expected,
                image_receipts(attachments)?,
            )
        }
        Dispatch::Interrupt {
            command_id,
            thread_id,
            run_id,
            hold_queue,
        } => {
            identity(run_id)?;
            if *hold_queue == Some(false) {
                return Err(Fault::Unsupported);
            }
            (command_id, thread_id, None, Accepted::Done, Vec::new())
        }
        Dispatch::Respond {
            command_id,
            thread_id,
            request_id,
            decision,
            feedback,
            answers,
            attachments_by_question_id,
        } => {
            identity(request_id)?;
            if decision.is_some() == answers.is_some()
                || (attachments_by_question_id.is_some() && answers.is_none())
                || feedback.as_ref().is_some_and(|text| {
                    decision.as_deref() != Some("decline")
                        || text.trim().is_empty()
                        || text.len() > 4096
                        || text.contains('\0')
                })
            {
                return Err(Fault::Invalid);
            }
            if !matches!(decision.as_deref(), None | Some("accept" | "decline")) {
                return Err(Fault::Denied);
            }
            (command_id, thread_id, None, Accepted::Done, Vec::new())
        }
    };
    identity(command)?;
    identity(thread_id)?;
    let attachment_grant = if shared.grant.is_some() && !images.is_empty() {
        Some(shared.attachment_grant().ok_or(Fault::Denied)?.clone())
    } else {
        None
    };
    let mut id = SupervisedId {
        launched_by: attachment_grant
            .as_ref()
            .map(|grant| grant.session.owner().to_owned()),
        project: space.id(),
        command: command.clone(),
        message,
        fingerprint,
        launch: false,
        images,
    };
    if attachment_grant.is_some() {
        id.images = id
            .images
            .into_iter()
            .map(ImageReceipt::into_native_upload)
            .collect();
    }
    let handle = engine.thread(thread_id).ok_or(Fault::Missing)?;
    let mut draft_owner = None;
    let visible = handle.read_open(|thread| {
        // Web and mobile also send an intent on start_immediately. Pin that
        // request before any wait or upload, then recheck under the send lock.
        if let Dispatch::Send {
            dispatch_mode:
                Mode::SteerActive { target_run_id } | Mode::RestartActive { target_run_id },
            ..
        } = &mut input
            && target_run_id.is_none()
        {
            *target_run_id = running(thread).map(|turn| thread.record().run_id(turn));
        }
        if id.command.starts_with("mcp:")
            && matches!(
                &input,
                Dispatch::Send {
                    dispatch_mode: Mode::StartImmediately {},
                    ..
                }
            )
        {
            draft_owner = shared.outside_draft_owner(thread, space).map(str::to_owned);
        }
        projection::visible(thread, space) || draft_owner.is_some()
    });
    if visible != Some(true) || !engine.spaces().contains(space) {
        return Err(Fault::Missing);
    }
    if matches!(attempt, Attempt::Reconcile) {
        check_root(space)?;
        let pending = engine.supervised_outcome(&id).ok_or(Fault::Unknown)?;
        return dispatched(receipt(pending).await?, expected);
    }
    let _ = handle.opened().recv().await;
    let staged = match &input {
        Dispatch::Respond {
            thread_id,
            command_id,
            request_id,
            attachments_by_question_id: Some(references),
            ..
        } => {
            Some(stage_answer(shared, space, thread_id, command_id, request_id, references).await?)
        }
        _ => None,
    };
    let registration = match &mut input {
        Dispatch::Send {
            thread_id,
            attachments,
            ..
        } if !attachments.is_empty() => Some(Registration {
            thread: thread_id.clone(),
            references: std::mem::take(attachments),
        }),
        _ => None,
    };
    let environment = shared.environment.clone();
    let accepted = deliver(
        shared,
        space,
        id,
        registration,
        false,
        move |_, space, id, images| {
            handle.act_supervised_from(
                space,
                id,
                images,
                draft_owner.as_deref(),
                |thread, catalog| {
                    // Recheck after writing private files, under the same thread lock as delivery.
                    if let Some(grant) = &attachment_grant
                        && (!grant.allows_attachments() || !thread.permits_outside_write(catalog))
                    {
                        return Err(Rejection::SettingsChanged);
                    }
                    if draft_owner.is_some() && !thread.record().unsent() {
                        return Err(Rejection::SettingsChanged);
                    }
                    input.action(
                        thread,
                        catalog,
                        &environment,
                        staged.as_ref().map(StagedAnswer::batch),
                    )
                },
            )
        },
    )
    .await?;
    dispatched(accepted, expected)
}

fn dispatched(accepted: Accepted, expected: Accepted) -> Result<(), Fault> {
    if accepted != expected {
        return Err(Fault::Unknown);
    }
    Ok(())
}

impl Dispatch {
    fn action(
        &self,
        thread: &Thread,
        catalog: &Catalog,
        environment: &str,
        files: Option<AnswerBatch>,
    ) -> Result<SupervisedAction<'_>, Rejection> {
        match self {
            Dispatch::Send {
                text,
                model_selection,
                dispatch_mode,
                ..
            } => {
                let model = thread.model(catalog);
                if let Some(selection) = model_selection {
                    let requested =
                        ids::selection(catalog, selection, environment, &thread.record().project)
                            .map_err(|_| Rejection::SettingsChanged)?;
                    if requested != model {
                        return Err(Rejection::SettingsChanged);
                    }
                } else if model.provider == globe_engine::accounts::Provider::Acp {
                    return Err(Rejection::SettingsChanged);
                }
                match dispatch_mode {
                    Mode::StartImmediately {} => Ok(SupervisedAction::Send { text, model }),
                    Mode::QueueAfterActive {} => {
                        running(thread).ok_or(Rejection::TurnEnded)?;
                        Ok(SupervisedAction::Queue { text, model })
                    }
                    Mode::SteerActive { target_run_id } | Mode::RestartActive { target_run_id } => {
                        let turn = running(thread).ok_or(Rejection::TurnEnded)?;
                        if target_run_id.as_ref() != Some(&thread.record().run_id(turn)) {
                            return Err(Rejection::TurnEnded);
                        }
                        if matches!(dispatch_mode, Mode::RestartActive { .. }) {
                            Ok(SupervisedAction::Restart { text, model, turn })
                        } else {
                            Ok(SupervisedAction::Steer { text, model, turn })
                        }
                    }
                    Mode::Unsupported => Err(Rejection::Invalid("Unsupported delivery mode.")),
                }
            }
            Dispatch::Interrupt { run_id, .. } => {
                let turn = running(thread).ok_or(Rejection::TurnEnded)?;
                if *run_id != thread.record().run_id(turn) {
                    return Err(Rejection::TurnEnded);
                }
                Ok(SupervisedAction::Interrupt(turn))
            }
            Dispatch::Respond {
                request_id,
                decision,
                feedback,
                answers,
                ..
            } => requests::answer(
                thread,
                catalog,
                request_id,
                decision.as_deref(),
                feedback.as_deref(),
                answers.as_ref(),
                files,
            ),
        }
    }
}
