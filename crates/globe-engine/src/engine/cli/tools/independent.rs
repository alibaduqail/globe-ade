//! A top-level thread has its own session and lifecycle. Its durable launch
//! receipt lets only the initiating conversation find it again across restarts.
pub(super) mod batch;
mod group;

use super::{
    InteractionMode, Model, Provider, Reply, Thread, ThreadHandle, Visibility, is_plan, lock,
    output, tasks,
};
use crate::{
    engine::{
        Accepted, Rejection, Space, SupervisedAction, SupervisedId, SupervisedLaunch,
        cli::{self, ThreadInfo},
    },
    history::WorkspaceChoice,
    thread::Action,
};
use globe_core::git::{RepositoryStatus, Workspace};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const MISSING: &str = "No accessible thread with that ID in this conversation.";
const INACTIVE: &str = "This tool session is no longer active.";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Launch {
    title: String,
    message: String,
    project_id: Option<String>,
    client_request_id: Option<String>,
    runtime_mode: Option<String>,
    #[serde(default)]
    interaction_mode: InteractionMode,
    workspace_strategy: Option<Checkout>,
    model_selection: Option<Selection>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "output_schema"
    )]
    output_schema: Option<serde_json::Value>,
}

fn output_schema<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(input).map(Some)
}

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "type",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Checkout {
    Root {
        branch: Option<String>,
    },
    Worktree {
        base_ref: Option<String>,
        #[serde(default)]
        start_from_origin: bool,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    instance_id: String,
    model: String,
}

fn builtin(id: &str) -> Result<Provider, String> {
    match id {
        "claude" | "claudeAgent" | "claudeCode" => Ok(Provider::Claude),
        "codex" => Ok(Provider::Codex),
        _ => Err("Select built-in Claude Code or Codex.".into()),
    }
}

impl Checkout {
    fn resolve(self, space: &Space) -> Result<(WorkspaceChoice, Option<String>), String> {
        use WorkspaceChoice::{NewWorktree, Project};
        let (workspace, branch) = match self {
            Self::Root { branch } => (Project, branch),
            Self::Worktree {
                start_from_origin: true,
                ..
            } => return Err("Choose a local base branch.".into()),
            Self::Worktree { base_ref, .. } => (NewWorktree, base_ref.filter(|s| s != "HEAD")),
        };
        let Some(branch) = branch else {
            return Ok((workspace, None));
        };
        if branch.is_empty()
            || branch.len() > 1024
            || branch.starts_with('-')
            || branch.chars().any(char::is_control)
        {
            return Err("Invalid local branch name.".into());
        }
        let repo = RepositoryStatus::read(&Workspace::repository(&space.root)?)?;
        if repo.branch.as_ref() != Some(&branch)
            && (workspace == Project || !repo.local_branches()?.contains(&branch))
        {
            return Err(
                "The root must keep its current branch. A worktree needs a local base branch."
                    .into(),
            );
        }
        Ok((workspace, (workspace == NewWorktree).then_some(branch)))
    }
}

pub(super) fn actor(parent: &ThreadHandle, key: &str) -> Result<(), String> {
    parent
        .read_open(|t| t.permits_tools(key) && t.record().visibility != Visibility::Archived)
        .filter(|ok| *ok)
        .map(|_| ())
        .ok_or_else(|| INACTIVE.into())
}

pub(super) fn require_history(parent: &ThreadHandle) -> Result<(), String> {
    if parent.read_open(Thread::shares_history) != Some(true) {
        return Err(output::HISTORY_OFF.into());
    }
    Ok(())
}

fn project(parent: &ThreadHandle, requested: Option<&str>) -> Result<Space, String> {
    parent
        .engine
        .spaces()
        .into_iter()
        .find(|s| s.id() == parent.slot.space && requested.is_none_or(|id| id == parent.slot.space))
        .ok_or_else(|| MISSING.into())
}

fn command(parent: &ThreadHandle, request: &str, launch: bool) -> Result<String, String> {
    if request.trim().is_empty() || request.len() > 256 || request.chars().any(char::is_control) {
        return Err("Use a client request ID between 1 and 256 bytes.".into());
    }
    let kind = if launch { "launch" } else { "send" };
    // These persisted receipt names are also reserved by the protocol 2 host.
    let ns = Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        format!("orbit.{kind}.{}", parent.id()).as_bytes(),
    );
    Ok(format!(
        "orbit.{kind}.{}",
        Uuid::new_v5(&ns, request.as_bytes())
    ))
}

pub(super) fn receipt(
    parent: &ThreadHandle,
    request: &str,
    launch: bool,
    body: &impl Serialize,
) -> Result<SupervisedId, String> {
    let command = command(parent, request, launch)?;
    let bytes = serde_json::to_vec(body).map_err(|_| "Invalid request.")?;
    Ok(SupervisedId {
        project: parent.slot.space.clone(),
        message: Some(format!("{command}.message")),
        command,
        fingerprint: Sha256::digest(bytes).into(),
        launch,
        launched_by: launch.then(|| parent.id().to_owned()),
        images: Vec::new(),
    })
}

pub(super) fn prompt(text: &str) -> Result<(), String> {
    if text.trim().is_empty()
        || text.len() > 256 * 1024
        || text.contains('\0')
        || text
            .trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
            .starts_with('/')
    {
        return Err("Enter a message of up to 256 KiB without a leading slash command.".into());
    }
    Ok(())
}

fn launch_receipt(thread: &Thread) -> Option<SupervisedId> {
    let record = thread.record();
    let key = if let Some(parent) = record.parent() {
        if parent.delegation.is_some() || parent.side_chat.is_some() {
            return None;
        }
        // An outside fork may have fewer inherited exchanges than its source run.
        if let Some((_, launch)) = record.outside_fork() {
            return Some(launch);
        }
        record
            .transfers
            .iter()
            .find(|(_, transfer)| {
                use crate::history::TransferState;
                transfer.source == parent.thread
                    && match transfer.state {
                        TransferState::Fork { .. } => {
                            transfer.turn.checked_add(1) == Some(parent.turn)
                        }
                        // The repository copy can omit unsafe exchanges before the selected run.
                        TransferState::RepositoryFork(_) => {
                            parent.turn > 0 && parent.turn - 1 <= transfer.turn
                        }
                        _ => false,
                    }
            })?
            .0
    } else {
        &record.deliveries.first()?.id
    };
    SupervisedId::from_delivery(key).filter(|id| id.launch)
}

pub(super) fn can_launch(t: &Thread) -> bool {
    t.open()
        && !t.record().unsent()
        && t.record().delegation().is_none()
        && t.record().board_agent().is_none()
        && !is_plan(t)
        && launch_receipt(t).is_none()
}

pub(super) fn owned(parent: &ThreadHandle, t: &Thread, archived: bool) -> Option<SupervisedId> {
    let record = t.record();
    if !t.supervised()
        || !t.shares_history()
        || (!archived && record.visibility == Visibility::Archived)
    {
        return None;
    }
    launch_receipt(t)
        .filter(|r| r.launched_by.as_deref() == Some(parent.id()) && r.project == parent.slot.space)
}

pub(super) fn find(
    parent: &ThreadHandle,
    id: &str,
    archived: bool,
) -> Result<ThreadHandle, String> {
    require_history(parent)?;
    parent
        .engine
        .thread(id)
        .filter(|h| h.slot.space == parent.slot.space && h.id() != parent.id())
        .filter(|h| {
            h.read_open(|t| owned(parent, t, archived))
                .flatten()
                .is_some()
        })
        .ok_or_else(|| MISSING.into())
}

fn others(parent: &ThreadHandle) -> impl Iterator<Item = ThreadHandle> + '_ {
    parent
        .engine
        .slots()
        .into_iter()
        .filter(|s| s.space == parent.slot.space && s.id != parent.id())
        .map(|s| parent.engine.handle(s))
}

fn capacity(parent: &ThreadHandle) -> Result<(), String> {
    if others(parent)
        .filter(|h| h.read(|t| t.at_work() && owned(parent, t, false).is_some()))
        .take(tasks::MAX_ACTIVE)
        .count()
        >= tasks::MAX_ACTIVE
    {
        return Err("Wait for a running thread to finish before starting another.".into());
    }
    Ok(())
}

pub(super) fn link(project: &str, id: &str) -> String {
    format!("[Open thread](globe://threads/{project}/{id})")
}

fn changed(parent: &ThreadHandle, id: &str, delivery: &str, run: Option<String>) -> Reply {
    Reply::Tool(
        json!({"threadId":id,"projectId":parent.slot.space,"link":link(&parent.slot.space,id),"delivery":delivery,"runId":run}),
    )
}

impl Launch {
    pub(super) fn start(
        self,
        parent: &ThreadHandle,
        key: &str,
        change: &str,
    ) -> Result<Reply, String> {
        prompt(&self.message)?;
        if let Some(schema) = &self.output_schema {
            super::output_schema::check_schema(schema)?;
        }
        let model = self.validate(parent)?;
        let id = receipt(
            parent,
            self.client_request_id.as_deref().unwrap_or(change),
            true,
            &self,
        )?;
        let handle = self.launch(parent, key, &id, model)?;
        Ok(changed(
            parent,
            handle.id(),
            "started",
            Some(output::run(handle.id(), 0)),
        ))
    }

    fn validate(&self, parent: &ThreadHandle) -> Result<Option<Model>, String> {
        if self.title.trim().is_empty()
            || self.title.chars().count() > 120
            || self.title.chars().any(char::is_control)
        {
            return Err("Use a single-line title of at most 120 characters.".into());
        }
        if self
            .runtime_mode
            .as_deref()
            .is_some_and(|m| m != "approval-required")
        {
            return Err("New threads require manual approval.".into());
        }
        let Some(choice) = &self.model_selection else {
            return Ok(None);
        };
        let model = Model {
            provider: builtin(&choice.instance_id)?,
            backend: None,
            id: (choice.model != "default").then(|| choice.model.clone()),
        };
        model.validate()?;
        parent.engine.catalog().check_policy(&model)?;
        Ok(Some(model))
    }

    fn launch(
        self,
        parent: &ThreadHandle,
        key: &str,
        id: &SupervisedId,
        selection: Option<Model>,
    ) -> Result<ThreadHandle, String> {
        require_history(parent)?;
        let space = project(parent, self.project_id.as_deref())?;
        let current = || {
            parent
                .read_open(|t| {
                    (can_launch(t) && t.permits_tools(key)).then(|| t.active_choice().clone())
                })
                .flatten()
                .ok_or(INACTIVE)
        };
        let model = match selection {
            Some(model) => model,
            None => current()?,
        };
        let engine = &parent.engine;
        let (pending, created) = if let Some(pending) = engine.supervised_outcome(id) {
            current()?;
            (pending, None)
        } else {
            if !space.root.is_dir() || space.root.canonicalize().ok().as_ref() != Some(&space.root)
            {
                return Err("The project folder is missing or has moved.".into());
            }
            let (workspace, base) = self
                .workspace_strategy
                .unwrap_or(Checkout::Root { branch: None })
                .resolve(&space)?;
            let _reservation = lock(&parent.slot.starting_child);
            current()?;
            if let Some(pending) = engine.supervised_outcome(id) {
                (pending, None)
            } else {
                let title = if id.message.is_some() {
                    capacity(parent)?;
                    self.title.trim()
                } else {
                    &self.title
                };
                let topic = group::at_launch(parent);
                let (pending, created) = engine.launch_independent(
                    &space,
                    id,
                    SupervisedLaunch {
                        text: &self.message,
                        title,
                        group: None,
                        model,
                        interaction: self.interaction_mode,
                        workspace,
                    },
                    base.as_deref(),
                    self.output_schema,
                );
                (pending, created.zip(topic))
            }
        };
        let Accepted::ThreadStarted(thread) = cli::accepted(pending)? else {
            return Err(cli::UNKNOWN.into());
        };
        actor(parent, key)?;
        let handle = find(parent, &thread, false)?;
        if let Some((id, topic)) = created
            && id == handle.id()
        {
            group::share(parent, key, &handle, &space, topic);
            actor(parent, key)?;
        }
        Ok(handle)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct List {
    project_id: Option<String>,
    client_request_id: Option<String>,
    limit: Option<usize>,
    #[serde(default)]
    include_settled: bool,
    #[serde(default)]
    include_archived: bool,
}

impl List {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        require_history(parent)?;
        project(parent, self.project_id.as_deref())?;
        let command = self
            .client_request_id
            .as_deref()
            .map(|q| command(parent, q, true))
            .transpose()?;
        let limit = self.limit.unwrap_or(30);
        if !(1..=100).contains(&limit) {
            return Err("Choose a limit between 1 and 100.".into());
        }
        let rows = others(parent)
            .filter_map(|h| {
                h.read_open(|t| {
                    let receipt = owned(parent, t, self.include_archived)?;
                    if !self.include_settled && t.settled()
                        || command.as_ref().is_some_and(|c| {
                            c != &receipt.command && !batch::matches(c, &receipt.command)
                        })
                    {
                        return None;
                    }
                    ThreadInfo::listed(t, true, parent.engine.thread_groups_enabled())
                })
                .flatten()
            })
            .collect();
        let Reply::Threads(rows) = output::threads(rows) else {
            unreachable!()
        };
        let more = rows.len() > limit;
        let threads = rows
            .into_iter()
            .take(limit)
            .map(|row| {
                let mut item = json!(row);
                item["link"] = json!(link(&row.project_id, &row.thread_id));
                item
            })
            .collect::<Vec<_>>();
        actor(parent, key)?;
        Ok(Reply::Tool(json!({"threads":threads,"hasMore":more})))
    }
}

#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum SendMode {
    #[default]
    #[serde(alias = "async")]
    Auto,
    Queue,
    Steer,
    Restart,
    Wait,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowUp {
    thread_id: String,
    environment_id: Option<String>,
    message: String,
    client_request_id: Option<String>,
    #[serde(default)]
    mode: SendMode,
}

impl FollowUp {
    pub(super) fn attached(thread_id: String, message: String) -> Self {
        Self {
            thread_id,
            message,
            environment_id: None,
            client_request_id: None,
            mode: SendMode::Auto,
        }
    }

    fn action<'a>(
        &'a self,
        thread: &Thread,
        catalog: &crate::models::Catalog,
    ) -> Result<SupervisedAction<'a>, Rejection> {
        let record = thread.record();
        if !record.session.requests().is_empty() || thread.stopping() {
            return Err(Rejection::Busy);
        }
        let model = thread.model(catalog);
        let text = &self.message;
        let Some(turn) = record
            .turn_count()
            .checked_sub(1)
            .filter(|_| record.session.turn_open())
        else {
            if self.mode == SendMode::Restart {
                return Err(Rejection::TurnEnded);
            }
            return Ok(SupervisedAction::Send { text, model });
        };
        Ok(match self.mode {
            SendMode::Restart => SupervisedAction::Restart { text, model, turn },
            SendMode::Auto | SendMode::Steer
                if thread.queue().live_turn().is_some()
                    && thread.supports_live_steering(catalog) =>
            {
                SupervisedAction::Steer { text, model, turn }
            }
            SendMode::Steer if model.provider == Provider::Claude => {
                SupervisedAction::Restart { text, model, turn }
            }
            SendMode::Steer => return Err(Rejection::TurnEnded),
            _ => SupervisedAction::Queue { text, model },
        })
    }

    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        change: &str,
    ) -> Result<Reply, String> {
        super::controls::local(self.environment_id.as_deref())?;
        prompt(&self.message)?;
        let id = &self.thread_id;
        let request = self.client_request_id.as_deref().unwrap_or(change);
        // Keep existing async and wait receipts valid across an upgrade.
        let receipt = match self.mode {
            SendMode::Auto | SendMode::Wait => {
                receipt(parent, request, false, &(id, &self.message))?
            }
            mode => receipt(parent, request, false, &(id, &self.message, mode))?,
        };
        self.deliver(parent, key, receipt, &[])
    }

    pub(super) fn deliver(
        self,
        parent: &ThreadHandle,
        key: &str,
        receipt: SupervisedId,
        attachments: &[crate::engine::ImageReceipt],
    ) -> Result<Reply, String> {
        let space = project(parent, None)?;
        let id = &self.thread_id;
        let (handle, child) = match tasks::child(parent, id) {
            Ok(child) => (child, true),
            Err(_) => (find(parent, id, false)?, false),
        };
        let _ = handle.opened().recv_blocking();
        // An idle follow-up competes with launches for the same slot. Hold the
        // reservation through submission, never while waiting for the result.
        let starting =
            (!child || !attachments.is_empty()).then(|| lock(&parent.slot.starting_child));
        if !attachments.is_empty()
            && (!space.root.is_dir()
                || space.root.canonicalize().as_ref().ok() != Some(&space.root)
                || handle.read_open(|t| t.open() && t.supervised() && !t.session_lost())
                    != Some(true))
        {
            return Err(MISSING.into());
        }
        if !child {
            let (unsent, active) = handle.read(|t| (t.record().unsent(), t.at_work()));
            if unsent && parent.read_open(batch::available) != Some(true) {
                return Err(INACTIVE.into());
            }
            if !active && parent.engine.supervised_outcome(&receipt).is_none() {
                capacity(parent)?;
            }
        }
        actor(parent, key)?;
        let (pending, fresh) =
            super::attachments::submit(parent, key, &receipt, attachments, |images, turn| {
                let mut fresh = false;
                let mut caller = None;
                let pending = handle.act_supervised_from(
                    &space,
                    &receipt,
                    images,
                    (!child).then_some(parent.id()),
                    |thread, catalog| {
                        let allowed = if child {
                            tasks::shared_with(thread, parent) && thread.supervised()
                        } else {
                            owned(parent, thread, false).is_some()
                        };
                        if !allowed || thread.record().visibility == Visibility::Archived {
                            return Err(Rejection::NotFound);
                        }
                        if let Some(turn) = turn {
                            caller = Some(super::attachments::guard(parent, key, turn)?);
                        }
                        let action = self.action(thread, catalog)?;
                        fresh = true;
                        Ok(action)
                    },
                );
                drop(caller);
                (pending, fresh)
            })?;
        drop(starting);
        let accepted = cli::accepted(pending)?;
        if child && fresh && !parent.track_task(&handle, Some(key)) {
            let _ = tasks::cancel(&handle);
            return Err("The parent stopped during delivery.".into());
        }
        actor(parent, key)?;
        if self.mode == SendMode::Wait {
            return super::runs::wait(parent, key, id, None, 45_000, false, false);
        }
        let encoded = receipt.encode().map_err(|_| cli::UNKNOWN)?;
        let (delivery, run, status) = match accepted {
            Accepted::Queued => {
                let restart = self.mode == SendMode::Restart || self.mode == SendMode::Steer;
                (
                    if restart { "restarted" } else { "queued" },
                    crate::thread::Queue::delivery_run(&encoded),
                    "queued",
                )
            }
            Accepted::Started | Accepted::Done => {
                let (run, steered) = handle
                    .read(|t| {
                        let delivery = t.record().deliveries.iter().find(|d| d.id == encoded)?;
                        Some((
                            t.record().run_id(delivery.turn?),
                            delivery.followup.is_some(),
                        ))
                    })
                    .ok_or(cli::UNKNOWN)?;
                (if steered { "steered" } else { "started" }, run, "running")
            }
            _ => return Err(cli::UNKNOWN.into()),
        };
        let mut result = json!({"threadId":id,"projectId":space.id(),"link":link(&space.id(),id),
            "messageId":receipt.message,"runId":run,"status":status,"delivery":delivery});
        if child {
            result["taskId"] = json!(id);
        }
        if delivery == "steered" {
            result["read"] = json!(true);
        }
        Ok(Reply::Tool(result))
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Organization {
    Settle,
    #[serde(alias = "unsettle")]
    Reopen,
    Pin,
    Unpin,
    MarkRead,
    #[serde(rename = "mark_unread", alias = "markUnread")]
    MarkUnread,
    Snooze,
    Unsnooze,
    Archive,
    Unarchive,
}

pub(super) fn organize(
    parent: &ThreadHandle,
    key: &str,
    id: &str,
    action: Organization,
    snoozed_until: Option<&str>,
) -> Result<Reply, String> {
    use Organization::*;
    let current = id == parent.id();
    let handle = if current {
        parent.clone()
    } else {
        find(parent, id, action == Unarchive)?
    };
    let until_ms = match (action, snoozed_until) {
        (Snooze, Some(when)) => Some(
            when.parse::<jiff::Timestamp>()
                .map_err(|_| "Use an ISO timestamp for snoozedUntil.")?
                .as_millisecond()
                .try_into()
                .map_err(|_| "Choose a future timestamp.")?,
        ),
        (_, Some(_)) => return Err("snoozedUntil requires snooze.".into()),
        _ => None,
    };
    actor(parent, key)?;
    if current && matches!(action, Settle | Reopen | Archive | Unarchive) {
        use crate::thread::Disposition;
        let disposition = if matches!(action, Settle | Reopen) {
            Disposition::Settle
        } else {
            Disposition::Archive
        };
        handle.client(|inner, _| {
            if inner.closed || !inner.thread.permits_tools(key) || is_plan(&inner.thread) {
                return Err(INACTIVE);
            }
            inner
                .thread
                .organize_after_turn(disposition, matches!(action, Settle | Archive))
        })?;
        return Ok(match action {
            Settle => Reply::Tool(json!({"threadId":id,"settlesWhenTurnEnds":true})),
            Archive => Reply::Tool(json!({"threadId":id,"archivesWhenTurnEnds":true})),
            _ => changed(parent, id, "updated", None),
        });
    }
    if matches!(action, Settle | Reopen) {
        cli::settle(&handle, action == Settle)?;
    } else {
        handle.client(|inner, catalog| {
            let thread = &mut inner.thread;
            if inner.closed
                || thread.held()
                || if current {
                    !thread.permits_tools(key) || is_plan(thread)
                } else {
                    owned(parent, thread, action == Unarchive).is_none()
                }
            {
                return Err(MISSING);
            }
            let change = match action {
                Pin | Unpin if thread.record().pinned != (action == Pin) => Action::TogglePin,
                MarkRead if thread.record().unread => Action::MarkRead,
                MarkUnread => {
                    thread.mark_unread();
                    return Ok(());
                }
                Snooze => Action::Snooze { until_ms },
                Unsnooze if matches!(thread.record().visibility, Visibility::Snoozed { .. }) => {
                    Action::Wake
                }
                Archive => Action::Archive,
                Unarchive if thread.record().visibility == Visibility::Archived => {
                    Action::Unarchive
                }
                _ => return Ok(()),
            };
            thread
                .perform(catalog, change)
                .map(|_| ())
                .map_err(|_| "Finish the thread or reopen it before changing its organization.")
        })?;
    }
    Ok(changed(parent, id, "updated", None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        archive::Worker,
        engine::Engine,
        history::{Delivered, Delivery, Record, Source},
    };
    use globe_core::{runtime::Permissions, session::SessionId};

    #[test]
    fn outside_transfer_keeps_a_filtered_fork_supervised_for_follow_ups_only() {
        let dir = tempfile::tempdir().unwrap();
        let space = Space {
            root: dir.path().canonicalize().unwrap(),
            name: "Project".into(),
            symbol: "P".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: None,
        };
        let engine = Engine::new(Some(Worker::start(dir.path().join("profile"))));
        engine.set_spaces(vec![space.clone()]);
        engine.loaded(&space.root);
        let owner = "mcp:reviewer";
        let mut source = Record::new_in_workspace(space.root.clone(), WorkspaceChoice::Project);
        let model = Model {
            provider: Provider::Codex,
            id: Some("fixture".into()),
            backend: None,
        };
        source.model = Some(model.clone());
        source.history_off = false;
        let launch = SupervisedId {
            project: space.id(),
            command: "launch".into(),
            message: Some("first".into()),
            fingerprint: [0; 32],
            launch: true,
            launched_by: Some(owner.into()),
            images: Vec::new(),
        };
        source.deliveries.push(Delivery {
            id: launch.encode().unwrap(),
            turn: Some(0),
            followup: None,
            cancelled: false,
            asked: Delivered::Prompt,
        });
        for (turn, prompt) in ["Authorization: Bearer private", "Review this"]
            .into_iter()
            .enumerate()
        {
            source.session.import_exchange(prompt.into(), "Done".into());
            source.sources.insert(
                turn,
                Source {
                    model: model.clone(),
                    session: Some(SessionId::new("private-session")),
                    ..Source::default()
                },
            );
        }
        let original = engine.adopt(source, space.model.clone());
        let fork = |id: &str| {
            engine.transfer_supervised(
                &space,
                owner,
                json!({
                    "action":"fork","threadId":id,"clientRequestId":id
                }),
                || true,
            )
        };
        let result = fork(original.id()).unwrap();
        let child = engine
            .thread(result["targetThreadId"].as_str().unwrap())
            .unwrap();
        assert!(child.permits_outside_changes(&space, Some(owner)));
        child.read(|thread| {
            let record = thread.record();
            assert_eq!(record.parent().unwrap().thread, original.id());
            assert_eq!(record.parent().unwrap().turn, 1);
            assert_eq!(record.turn_count(), 1);
            assert_eq!(
                record.session.turns()[0].prompt.as_deref(),
                Some("Review this")
            );
            assert_eq!(thread.choice(), &model);
            assert_eq!(record.permissions, Permissions::Manual);
            assert!(record.resume(&model).is_none());
            assert!(thread.agent().is_none() && !thread.at_work());
            assert!(record.deliveries.is_empty() && thread.queue().is_empty());
            assert!(!can_launch(thread));
        });
        assert!(fork(child.id()).is_err());
        assert_eq!(engine.project_threads(&space).len(), 2);
        engine.shutdown();
    }
}
