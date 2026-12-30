//! A provider can name its own delegated children. The native host derives the
//! project, checkout, current model and grants from the running parent.
mod attachments;
mod controls;
mod desktop;
pub mod devices;
pub mod environment;
mod independent;
pub mod mcp_servers;
mod output_schema;
mod project_clone;
pub mod project_create;
pub mod project_delete;
pub mod project_update;
mod projects;
mod questions;
mod queue;
mod runs;
mod schedules;
mod search;
mod structured;
mod tasks;
pub mod theme;
mod timeline;
mod transfer;
mod upload_http;
mod workflows;
pub(super) mod worktree_handoff;

use super::{
    Engine, InteractionMode, Model, Permissions, Provider, Reply, ThreadHandle, lock, output,
    widgets::{self, Action as Widget},
};
use crate::{history::Visibility, mcp_gateway::ReadTool, thread::Thread};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Mutex, mpsc},
};
pub use tasks::{DelegationRequest, Isolation, Mode, Target};

type DesktopReply = Result<Value, String>;

#[derive(Serialize, Deserialize)]
pub enum DesktopAction {
    Browser(Value),
    Secret(Box<super::secrets::Request>),
    Forge(Box<super::forge::Confirmation>),
    DevicePair {
        secret_ref: String,
    },
    ProjectClone {
        project: String,
        source: String,
        destination: String,
    },
    EnvironmentPreferences(environment::Action),
    McpServers(mcp_servers::Action),
    PeerLink(mcp_servers::Action),
    PeerDestination {
        project: String,
        choices: Vec<String>,
    },
    PeerHandoff {
        project: String,
        source_thread: String,
        destination: String,
        title: String,
        copy: globe_core::portable::ThreadCopy,
        #[serde(default)]
        has_patch: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation_prompt: Option<String>,
    },
    ProjectCreate(Box<project_create::Registration>),
    ProjectDelete(Box<project_delete::Deletion>),
    ProjectUpdate(Box<project_update::Edit>),
    Devices(Box<devices::Request>),
    Theme(theme::Action),
    Confirm(Box<super::workflows::Confirmation>),
    WorktreeSetup(Box<worktree_handoff::SetupReview>),
    QueueSetup(Box<worktree_handoff::BackgroundSetup>, (u64, u64)),
    Cancel,
    HtmlPreview(super::renders::Preview),
    Schedule(Box<super::schedules::Spec>),
}

#[derive(Default)]
pub(in crate::engine) struct Tools {
    uploads: attachments::Uploads,
    pub(super) visuals: Mutex<()>,
    preview_epoch: std::sync::OnceLock<uuid::Uuid>,
    preview_revision: std::sync::atomic::AtomicU64,
    requests: Mutex<HashMap<String, mpsc::SyncSender<DesktopReply>>>,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "name",
    content = "arguments",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Tool {
    Board {
        name: String,
        arguments: Value,
        request_id: String,
    },
    SessionFeatures {},
    OrchestratorCapabilities {},
    LinkPullRequest(Box<super::links::Input>),
    LinkPullRequests(Box<super::links::Input>),
    ListThreadPullRequests(Box<super::links::Input>),
    UnlinkPullRequest(Box<super::links::Input>),
    UnlinkPullRequests(Box<super::links::Input>),
    WatchPullRequest(Box<super::links::Input>),
    UnwatchPullRequest(Box<super::links::Input>),
    LinkIssue(Box<super::links::Input>),
    UnlinkIssue(Box<super::links::Input>),
    ListThreadIssues(Box<super::links::Input>),
    DelegateTask(Box<DelegationRequest>),
    PullRequestCreate(Box<super::forge::Create>),
    PullRequestUpdate(Box<super::forge::Update>),
    PullRequestRespond(Box<super::forge::Respond>),
    PullRequestReview(Box<super::forge::Review>),
    PullRequestMerge(Box<super::forge::Merge>),
    CiRerun(Box<super::forge::Rerun>),
    ListIssues(Box<super::issues::List>),
    ReadIssue(Box<super::issues::Read>),
    CreateIssue(Box<super::issues::Create>),
    CommentOnIssue(Box<super::issues::Comment>),
    SetIssueState(Box<super::issues::SetState>),
    PullRequestRead(Box<super::forge::Read>),
    PullRequestList(Box<super::forge::List>),
    CiLogs(Box<super::forge::Logs>),
    TaskList {},
    T3BackgroundWait {
        task_ids: Vec<String>,
        #[serde(default = "wait_by_default")]
        waiting: bool,
        #[serde(default)]
        needs_user_action: bool,
    },
    ScheduleTask(Box<super::schedules::Proposal>),
    ListScheduledTasks(schedules::List),
    DeleteScheduledTask(schedules::Delete),
    RunScheduledTaskNow(schedules::RunNow),
    TaskStatus {
        task_id: String,
    },
    TaskCancel {
        task_id: String,
    },
    T3ThreadLaunch(Box<independent::Launch>),
    CreateThreads(independent::batch::Batch),
    T3ThreadList(environment::Routed<independent::List, environment::ThreadList>),
    T3ThreadSearch(search::Search),
    T3McpServersRead(mcp_servers::Read),
    T3McpServerUpdate(Box<mcp_servers::Update>),
    T3EnvironmentPreferencesUpdate(environment::Update),
    T3EnvironmentRead(environment::Routed<environment::Read>),
    T3EnvironmentLinks {},
    T3EnvironmentLink(environment::Link),
    T3ThreadHandoff(environment::Handoff),
    T3EnvironmentUnlink(environment::Unlink),
    T3ProjectDelete(project_delete::ProjectDelete),
    T3ProjectList(environment::Routed<projects::ProjectList>),
    T3ProjectRead(environment::Routed<projects::ProjectRead>),
    T3ProjectUpdate(project_update::ProjectUpdate),
    T3ProjectClone(Box<project_clone::ProjectClone>),
    T3ProjectCreate(project_create::ProjectCreate),
    ReadPullRequestGuide(Box<super::forge::ReadGuide>),
    WritePullRequestGuides(Box<super::forge::WriteGuides>),
    T3WorktreeStatus(projects::WorktreeStatus),
    T3WorktreeHandoff(worktree_handoff::Handoff),
    DeviceList(devices::List),
    DeviceOpen(devices::Open),
    DeviceScreenshot(devices::Screenshot),
    DeviceClose(devices::Close),
    T3ThemeRead(theme::Read),
    T3ThemeSet(Box<theme::Set>),
    T3WidgetList {},
    T3WidgetSet(widgets::Set),
    T3WidgetDelete {
        id: widgets::Id,
    },
    T3WorktreeList(projects::WorktreeList),
    T3Workflow(Box<workflows::Request>),
    T3WorkflowStop(workflows::Stop),
    T3PendingRequest(questions::Request),
    T3ThreadConfigure(Box<controls::Configure>),
    T3ThreadInterrupt(controls::Interrupt),
    T3ThreadUpdate(controls::Update),
    T3ThreadGroup(controls::Group),
    T3ThreadTransfer(Box<transfer::Request>),
    T3Queue(queue::Request),
    T3ThreadOrganize {
        thread_id: Option<String>,
        action: independent::Organization,
        snoozed_until: Option<String>,
    },
    T3ThreadRead(Box<environment::Routed<timeline::Read>>),
    T3AttachmentPrepareUpload(attachments::Prepare),
    T3AttachmentDiscard(attachments::Discard),
    T3ThreadSendAttachments(attachments::SendAttachments),
    T3ThreadSend(independent::FollowUp),
    T3SubmitOutput {
        json: String,
    },
    T3ThreadWait {
        thread_id: String,
        environment_id: Option<String>,
        run_id: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        until_delegated_work_settled: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        until_output: bool,
    },
    HtmlPreview {
        html: Option<String>,
        path: Option<std::path::PathBuf>,
        width: Option<u16>,
        appearance: Option<String>,
    },
    HtmlRender {
        html: Option<String>,
        path: Option<std::path::PathBuf>,
        title: String,
        height: u16,
    },
    RequestSecret(Box<super::secrets::Request>),
    DevicePair {
        secret_ref: String,
    },
    T3PreviewList {
        cursor: Option<usize>,
        limit: Option<std::num::NonZeroUsize>,
    },
    T3PreviewClose {
        tab_id: uuid::Uuid,
    },
    Preview {
        action: Box<super::browser::Action>,
        tab_id: Option<String>,
    },
}

fn wait_by_default() -> bool {
    true
}

impl Tool {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        change: &str,
        peer: Option<&std::os::unix::net::UnixStream>,
    ) -> Result<Reply, String> {
        let engine = &parent.engine;
        let (plan, delegated, board) = parent.read(|thread| {
            let waiting_self =
                matches!(&self, Self::T3PendingRequest(args) if args.waiting_self(thread, key));
            let discovery =
                matches!(&self, Self::SessionFeatures {}) && thread.has_tool_session(key);
            if (!thread.permits_tools(key) && !waiting_self && !discovery)
                || thread.record().visibility == Visibility::Archived
            {
                return Err("This tool session is no longer active.");
            }
            Ok((
                is_plan(thread),
                thread.record().delegation().is_some(),
                thread.record().board_agent(),
            ))
        })?;
        if board.is_some() != matches!(self, Self::Board { .. }) {
            return Err("This tool is unavailable in this session.".into());
        }
        let readonly = matches!(
            self,
            Self::SessionFeatures {}
                | Self::OrchestratorCapabilities {}
                | Self::TaskList {}
                | Self::T3BackgroundWait { .. }
                | Self::ListScheduledTasks(_)
                | Self::TaskStatus { .. }
                | Self::ReadIssue(_)
                | Self::ListIssues(_)
                | Self::PullRequestRead(_)
                | Self::PullRequestList(_)
                | Self::CiLogs(_)
                | Self::ListThreadPullRequests(_)
                | Self::ListThreadIssues(_)
                | Self::T3ThreadList(_)
                | Self::T3McpServersRead(_)
                | Self::T3EnvironmentRead(_)
                | Self::T3EnvironmentLinks {}
                | Self::T3ProjectList(_)
                | Self::T3ProjectRead(_)
                | Self::ReadPullRequestGuide(_)
                | Self::T3WorktreeStatus(_)
                | Self::DeviceList(_)
                | Self::DeviceScreenshot(_)
                | Self::T3ThemeRead(_)
                | Self::T3WidgetList {}
                | Self::T3WorktreeList(_)
                | Self::T3ThreadSearch(_)
                | Self::T3ThreadRead(_)
                | Self::T3SubmitOutput { .. }
                | Self::T3ThreadWait { .. }
                | Self::HtmlPreview { .. }
                | Self::HtmlRender { .. }
                | Self::T3PreviewList { .. }
        ) || matches!(&self, Self::T3Workflow(args) if args.readonly())
            || matches!(&self, Self::T3PendingRequest(args) if args.readonly())
            || matches!(&self, Self::T3ThreadConfigure(args) if args.readonly())
            || matches!(&self, Self::T3ThreadTransfer(args) if args.readonly())
            || matches!(&self, Self::T3Queue(args) if args.readonly())
            || matches!(&self, Self::Preview {action, ..} if action.read_only());
        if plan && !readonly {
            return Err("Leave plan mode before performing this action.".into());
        }
        match self {
            Self::Board {
                name,
                arguments,
                request_id,
            } => {
                let agent = board.ok_or("This session has no board role.")?;
                if request_id.is_empty()
                    || request_id.len() > 512
                    || !parent.allows_board(key, agent)
                {
                    return Err("This board request is no longer valid.".into());
                }
                let call = engine
                    .0
                    .board
                    .get()
                    .ok_or("The message board is offline.")?;
                // MCP request ids repeat across sessions. Only the opaque result
                // of this derivation may reach a saved board entry.
                let id = uuid::Uuid::new_v5(
                    &uuid::Uuid::NAMESPACE_OID,
                    format!("{key}:{request_id}").as_bytes(),
                );
                let text = call(crate::engine::BoardCall {
                    thread: parent.id().to_owned(),
                    key: key.to_owned(),
                    agent,
                    name,
                    arguments,
                    id: id.to_string(),
                })?;
                Ok(Reply::Tool(Value::String(text)))
            }
            Self::SessionFeatures {} => Ok(Reply::Tool(
                json!({"threadGroupsEnabled":engine.thread_groups_enabled()}),
            )),
            Self::OrchestratorCapabilities {} => {
                Ok(Reply::Tool(capabilities(parent, !plan && !delegated)))
            }
            Self::DelegateTask(request) => {
                if delegated {
                    return Err("A delegated agent cannot start another agent.".into());
                }
                request.start(parent, change, Some(key))
            }
            Self::ScheduleTask(proposal) => desktop::send(
                parent,
                DesktopAction::Schedule(Box::new(proposal.prepare(parent)?)),
            ),
            Self::ListScheduledTasks(input) => input.run(parent, key, peer),
            Self::DeleteScheduledTask(input) => input.run(parent, key, peer),
            Self::RunScheduledTaskNow(input) => input.run(parent, key, peer),
            Self::TaskList {} => Ok(output::threads(tasks::children(parent))),
            Self::T3BackgroundWait {
                task_ids,
                waiting,
                needs_user_action,
            } => {
                use globe_core::session::TaskWait;
                if !(1..=20).contains(&task_ids.len())
                    || task_ids.iter().any(|id| id.trim().is_empty())
                {
                    return Err("Choose 1 to 20 background task IDs.".into());
                }
                let mut ids = Vec::new();
                for id in task_ids {
                    let id = id.trim().to_owned();
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                let wait = match (waiting, needs_user_action) {
                    (false, _) => TaskWait::Detached,
                    (true, true) => TaskWait::NeedsUser,
                    (true, false) => TaskWait::Working,
                };
                let matched = parent.act(crate::engine::By::Engine, |inner| {
                    let thread = &mut inner.thread;
                    if !thread.permits_tools(key)
                        || thread.record().visibility == Visibility::Archived
                    {
                        return Err("This tool session is no longer active.");
                    }
                    Ok(thread.wait_for_background(&ids, wait))
                })?;
                if waiting && matched.is_empty() {
                    return Err(
                        "No running background shell or monitor matched these IDs in this thread."
                            .into(),
                    );
                }
                ids.retain(|id| !matched.contains(id));
                Ok(Reply::Tool(json!({"matched":matched,"unmatched":ids})))
            }
            Self::PullRequestCreate(input) => input.run(parent, key, peer),
            Self::PullRequestUpdate(input) => input.run(parent, key, peer),
            Self::PullRequestRespond(input) => input.run(parent, key, peer),
            Self::PullRequestReview(input) => input.run(parent, key, peer),
            Self::PullRequestMerge(input) => input.run(parent, key, peer),
            Self::CiRerun(input) => input.run(parent, key, peer),
            Self::ListIssues(input) => input.run(parent, key),
            Self::ReadIssue(input) => input.run(parent, key),
            Self::CreateIssue(input) => super::issues::Write::Create(*input).run(parent, key, peer),
            Self::CommentOnIssue(input) => {
                super::issues::Write::Comment(*input).run(parent, key, peer)
            }
            Self::SetIssueState(input) => {
                super::issues::Write::SetState(*input).run(parent, key, peer)
            }
            Self::PullRequestRead(input) => input.run(parent, key),
            Self::PullRequestList(input) => input.run(parent, key),
            Self::CiLogs(input) => input.run(parent, key),
            Self::LinkPullRequest(args) => args.run(super::links::Op::LinkPullRequest, parent, key),
            Self::LinkPullRequests(args) => {
                args.run(super::links::Op::LinkPullRequests, parent, key)
            }
            Self::ListThreadPullRequests(args) => {
                args.run(super::links::Op::ListThreadPullRequests, parent, key)
            }
            Self::UnlinkPullRequest(args) => {
                args.run(super::links::Op::UnlinkPullRequest, parent, key)
            }
            Self::UnlinkPullRequests(args) => {
                args.run(super::links::Op::UnlinkPullRequests, parent, key)
            }
            Self::WatchPullRequest(args) => {
                args.run(super::links::Op::WatchPullRequest, parent, key)
            }
            Self::UnwatchPullRequest(args) => {
                args.run(super::links::Op::UnwatchPullRequest, parent, key)
            }
            Self::LinkIssue(args) => args.run(super::links::Op::LinkIssue, parent, key),
            Self::UnlinkIssue(args) => args.run(super::links::Op::UnlinkIssue, parent, key),
            Self::ListThreadIssues(args) => {
                args.run(super::links::Op::ListThreadIssues, parent, key)
            }
            Self::TaskStatus { task_id } => tasks::read(parent, &task_id, 2),
            Self::T3ThreadLaunch(input) => input.start(parent, key, change),
            Self::CreateThreads(input) => input.run(parent, key, change),
            Self::T3ThreadList(input) => input.run(
                parent,
                key,
                peer,
                ReadTool::ThreadList,
                independent::List::run,
            ),
            Self::T3ThreadSearch(input) => input.run(parent, key),
            Self::T3McpServersRead(input) => input.run(parent, key, peer),
            Self::T3McpServerUpdate(input) => input.run(parent, key, peer),
            Self::T3EnvironmentPreferencesUpdate(input) => input.run(parent, key, peer),
            Self::T3EnvironmentRead(input) => input.run(
                parent,
                key,
                peer,
                ReadTool::Environment,
                environment::Read::run,
            ),
            Self::T3EnvironmentLinks {} => environment::links(parent, key, peer),
            Self::T3EnvironmentLink(input) => input.run(parent, key, peer),
            Self::T3ThreadHandoff(input) => input.run(parent, key, peer),
            Self::T3EnvironmentUnlink(input) => input.run(parent, key, peer),
            Self::T3ProjectDelete(input) => input.run(parent, key, peer),
            Self::T3ProjectList(input) => input.run(
                parent,
                key,
                peer,
                ReadTool::ProjectList,
                projects::ProjectList::run,
            ),
            Self::T3ProjectRead(input) => input.run(
                parent,
                key,
                peer,
                ReadTool::ProjectRead,
                projects::ProjectRead::run,
            ),
            Self::T3ProjectUpdate(input) => input.run(parent, key, peer),
            Self::T3ProjectClone(input) => input.run(parent, key, peer, change),
            Self::T3ProjectCreate(input) => input.run(parent, key, peer),
            Self::ReadPullRequestGuide(input) => input.run(parent, key),
            Self::WritePullRequestGuides(input) => input.run(parent, key),
            Self::T3WorktreeStatus(input) => input.run(parent, key),
            Self::T3WorktreeHandoff(input) => input.run(parent, key, peer),
            Self::DeviceList(input) => input.run(parent, key, peer),
            Self::DeviceOpen(input) => input.run(parent, key, peer),
            Self::DeviceScreenshot(input) => input.run(parent, key, peer),
            Self::DeviceClose(input) => input.run(parent, key, peer),
            Self::T3ThemeRead(input) => input.run(parent, key, peer),
            Self::T3ThemeSet(input) => input.run(parent, key, peer),
            Self::T3WidgetList {} => Widget::List.run(parent, key, peer),
            Self::T3WidgetSet(input) => Widget::Set(input).run(parent, key, peer),
            Self::T3WidgetDelete { id } => Widget::Delete(id).run(parent, key, peer),
            Self::T3WorktreeList(input) => input.run(parent, key),
            Self::T3Workflow(input) => input.run(parent, key, peer),
            Self::T3WorkflowStop(input) => input.run(parent, key),
            Self::T3PendingRequest(input) => input.run(parent, key, peer),
            Self::T3ThreadConfigure(input) => input.run(parent, key),
            Self::T3ThreadInterrupt(input) => input.run(parent, key, change),
            Self::T3ThreadUpdate(input) => input.run(parent, key, change),
            Self::T3ThreadGroup(input) => input.run(parent, key, change),
            Self::T3ThreadTransfer(input) => input.run(parent, key, change, peer),
            Self::T3Queue(input) => input.run(parent, key),
            Self::T3ThreadOrganize {
                thread_id,
                action,
                snoozed_until,
            } => independent::organize(
                parent,
                key,
                thread_id.as_deref().unwrap_or(parent.id()),
                action,
                snoozed_until.as_deref(),
            ),
            Self::T3ThreadRead(input) => {
                input.run(parent, key, peer, ReadTool::ThreadRead, timeline::Read::run)
            }
            Self::T3AttachmentPrepareUpload(input) => input.run(parent, key),
            Self::T3AttachmentDiscard(input) => input.run(parent, key),
            Self::T3ThreadSendAttachments(input) => input.run(parent, key, change),
            Self::T3SubmitOutput { json } => structured::submit(parent, key, &json),
            Self::T3ThreadWait {
                thread_id,
                environment_id,
                run_id,
                timeout_ms,
                until_delegated_work_settled,
                until_output,
            } => {
                controls::local(environment_id.as_deref())?;
                runs::wait(
                    parent,
                    key,
                    &thread_id,
                    run_id.as_deref(),
                    timeout_ms.unwrap_or(30_000).min(45_000),
                    until_delegated_work_settled,
                    until_output,
                )
            }
            Self::TaskCancel { task_id } => {
                let child = tasks::child(parent, &task_id)?;
                tasks::cancel(&child)?;
                Ok(Reply::changed(task_id, "interruptRequested"))
            }
            Self::T3ThreadSend(input) => input.run(parent, key, change),
            Self::HtmlPreview {
                html,
                path,
                width,
                appearance,
            } => {
                let width = width.unwrap_or(728);
                if !(240..=1600).contains(&width)
                    || !matches!(appearance.as_deref(), None | Some("light" | "dark"))
                {
                    return Err(
                        "Choose a width from 240 to 1600 and light or dark appearance.".into(),
                    );
                }
                let document = super::renders::prepare(parent, html, path)?;
                desktop::send(
                    parent,
                    DesktopAction::HtmlPreview(super::renders::Preview {
                        document,
                        width,
                        appearance,
                    }),
                )
            }
            Self::HtmlRender {
                html,
                path,
                title,
                height,
            } => {
                let document = super::renders::prepare(parent, html, path)?;
                super::renders::publish(parent, key, &title, height, &document)
            }
            Self::RequestSecret(request) => {
                request.validate()?;
                let timeout = request.timeout() + std::time::Duration::from_secs(2);
                desktop::private(parent, key, peer, DesktopAction::Secret(request), timeout)
            }
            Self::DevicePair { secret_ref } => {
                if uuid::Uuid::try_parse(&secret_ref).is_err() {
                    return Err("Select an issued pairing reference.".into());
                }
                desktop::private(
                    parent,
                    key,
                    peer,
                    DesktopAction::DevicePair { secret_ref },
                    std::time::Duration::from_secs(300),
                )
            }
            Self::T3PreviewList { cursor, limit } => {
                let Reply::Tool(status) = desktop::browser(parent, json!({"kind":"list"}))? else {
                    return Err("The browser did not return a tab list.".into());
                };
                Ok(Reply::Tool(engine.0.tools.preview_list(
                    parent.id(),
                    &status,
                    cursor.unwrap_or(0),
                    limit.map_or(20, |n| n.get().min(50)),
                )))
            }
            Self::T3PreviewClose { tab_id } => {
                desktop::browser(parent, json!({"kind":"close","tabId":tab_id}))?;
                Ok(Reply::Tool(json!({})))
            }
            Self::Preview { action, tab_id } => {
                let mut request =
                    serde_json::to_value(action).map_err(|_| "Invalid browser action.")?;
                if let Some(tab) = tab_id {
                    request["tabId"] = Value::String(tab);
                }
                desktop::browser(parent, request)
            }
        }
    }
}

pub(super) fn confirm(
    parent: &ThreadHandle,
    key: &str,
    peer: &std::os::unix::net::UnixStream,
    request: super::forge::Confirmation,
) -> Result<Reply, String> {
    desktop::private(
        parent,
        key,
        Some(peer),
        DesktopAction::Forge(Box::new(request)),
        std::time::Duration::from_secs(300),
    )
}

pub(super) fn is_plan(thread: &Thread) -> bool {
    thread.record().permissions == Permissions::Plan
        || thread.record().interaction == InteractionMode::Plan
        || matches!(
            thread.agent_modes(),
            Some((Permissions::Plan, _) | (_, InteractionMode::Plan))
        )
}

impl ThreadHandle {
    fn stop_workflow(&self, id: &str, from_other_thread: bool) -> Result<(), String> {
        let receipt = self.client(|inner, _| {
            if inner.closed || is_plan(&inner.thread) {
                return Err("A live thread outside plan mode is required.".into());
            }
            if from_other_thread && !inner.thread.supervised() {
                return Err("Only a supervised child can be stopped from another thread.".into());
            }
            inner.thread.request_workflow_stop(id)
        })?;
        receipt.wait()
    }
}

fn capabilities(parent: &ThreadHandle, can_delegate: bool) -> Value {
    let catalog = parent.engine.catalog();
    let choices: Vec<_> = catalog
        .groups()
        .iter()
        .map(|group| {
            let models: Vec<_> = group
                .entries
                .iter()
                .map(|entry| {
                    json!({
                        "id":entry.id,"name":entry.name,"efforts":entry.efforts,
                    })
                })
                .collect();
            json!({"driverKind":driver(group.provider),"providerInstanceId":controls::instance(group.provider,group.backend.as_deref()),
            "name":group.name,"models":models,"defaultModel":group.configured})
        })
        .collect();
    let sharing = parent.read(Thread::shares_history);
    json!({"providers":choices,"canDelegate":sharing && can_delegate,"canLaunch":sharing && parent.read(independent::can_launch),"projectId":parent.slot.space,"isolation":["shared","worktree"],
        "features":{
            "appOwnedSubagents":true,
            "asyncPolling":true,
            "cancellation":true,
            "batchThreadCreation":sharing && parent.read(independent::batch::available),
            "threadManagement":true,
            "threadGroups":parent.engine.thread_groups_enabled(),
            "incrementalThreadRead":true,
            "scheduledTasks":true,
            "maxBatchThreads":independent::batch::LIMIT
        },
        "runtimeMode":"approval-required","maxConcurrentTasks":tasks::MAX_ACTIVE,
        "browser":desktop::BROWSER})
}

fn driver(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "claude",
        Provider::Codex => "codex",
        Provider::Acp => "acp",
    }
}
