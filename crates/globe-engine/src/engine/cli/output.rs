use super::super::{Space, space_id};
pub(super) use crate::thread::questions::run;
use crate::{
    accounts::Provider,
    history::Visibility,
    thread::{State, Thread},
};
use globe_core::{
    runtime::{InteractionMode, Permissions},
    session::{ItemContent, Outcome, TurnState},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
pub enum Reply {
    Projects(Vec<Project>),
    Renders(Vec<super::renders::Item>),
    Tool(serde_json::Value),
    Schedules(Vec<super::schedules::Task>),
    Workflows(Box<super::workflows::Snapshot>),
    Threads(Vec<ThreadInfo>),
    Show(Box<Detail>),
    Changed(Change),
    Finished(super::RunResult),
}

impl Reply {
    pub(super) fn changed(thread_id: String, delivery: &str) -> Self {
        Self::Changed(Change {
            thread_id,
            delivery: delivery.to_owned(),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub thread_id: String,
    pub delivery: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub title: String,
    pub workspace_root: PathBuf,
}

pub(super) fn projects(spaces: &[Space]) -> Reply {
    Reply::Projects(
        spaces
            .iter()
            .map(|s| Project {
                id: s.id(),
                title: s.name.clone(),
                workspace_root: s.root.clone(),
            })
            .collect(),
    )
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadInfo {
    pub thread_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub side_chat: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_chat_context_thread_id: Option<String>,
    pub title: String,
    pub workspace_root: PathBuf,
    pub worktree_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_path: Option<PathBuf>,
    pub branch: Option<String>,
    pub provider: String,
    pub model: Option<String>,
    pub permissions: String,
    pub interaction_mode: InteractionMode,
    pub status: String,
    pub waiting_for_input: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<globe_core::thread_group::ThreadGroup>,
    #[serde(default)]
    pub unread: bool,
    pub settled: bool,
    pub snoozed: bool,
    pub archived: bool,
    pub queued: usize,
    pub updated_at_ms: u64,
}

impl ThreadInfo {
    pub(super) fn listed(thread: &Thread, all: bool, groups: bool) -> Option<Self> {
        (!thread.vacant() && (all || thread.open() && thread.record().side_chat_parent().is_none()))
            .then(|| Self::of(thread, groups))
    }

    fn of(thread: &Thread, groups: bool) -> Self {
        let record = thread.record();
        let status = match thread.state() {
            State::Preparing(_) | State::Saving => "preparing",
            // An in-flight submission has no turn to inspect or interrupt yet.
            State::Running if !record.session.turn_open() => "preparing",
            State::Running => "running",
            State::Waiting => "waiting",
            State::Stopping => "stopping",
            State::Error => "error",
            State::Failed => "failed",
            State::CutOff => "cutOff",
            State::Stopped => "stopped",
            State::Background => "background",
            State::Done => "completed",
            State::Draft => "draft",
            State::New => "new",
        };
        let model = thread.active_choice();
        let provider = match model.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Acp => "acp",
        };
        let permissions = match record.permissions {
            Permissions::Manual => "supervised",
            Permissions::Plan => "plan",
            Permissions::Edits => "edits",
            Permissions::Auto => "auto",
            Permissions::Bypass => "fullAccess",
        };
        Self {
            thread_id: record.id.clone(),
            latest_run_id: record
                .turn_count()
                .checked_sub(1)
                .map(|index| record.run_id(index)),
            project_id: space_id(&record.project),
            parent_thread_id: record
                .parent()
                .filter(|p| p.delegation.is_some() || p.side_context.is_some())
                .map(|p| p.thread.clone()),
            side_chat: record.side_chat_parent().is_some(),
            side_chat_context_thread_id: record
                .side_context()
                .filter(|_| record.side_chat_parent().is_none())
                .map(|source| source.thread.clone()),
            title: record.heading().into_owned(),
            workspace_root: record.project.clone(),
            worktree_path: record.worktree().map(|_| thread.working_directory()),
            repository_path: record
                .repository_fork()
                .map(|f| f.destination.path().to_owned()),
            branch: thread.branch_name().map(str::to_owned),
            provider: provider.into(),
            model: model.id.clone(),
            permissions: permissions.into(),
            interaction_mode: record.interaction,
            status: status.into(),
            waiting_for_input: thread.state() == State::Waiting,
            pinned: record.pinned,
            group: record.group.clone().filter(|_| groups),
            unread: record.unread,
            settled: record.settled,
            snoozed: record.visibility.snoozed(),
            archived: record.visibility == Visibility::Archived,
            queued: thread.queue().len(),
            updated_at_ms: record.updated_ms,
        }
    }
}

pub(super) fn threads(mut rows: Vec<ThreadInfo>) -> Reply {
    rows.sort_unstable_by(|a, b| {
        b.updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.thread_id.cmp(&b.thread_id))
    });
    Reply::Threads(rows)
}

#[derive(Serialize, Deserialize)]
pub struct Detail {
    pub thread: ThreadInfo,
    pub messages: Vec<Message>,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub role: String,
    pub text: String,
    pub run_id: Option<String>,
}

pub(super) fn detail(thread: &Thread, count: usize, groups: bool) -> Result<Reply, String> {
    messages(thread, count, false, groups)
}

pub(super) const HISTORY_OFF: &str = "To share this thread with agents, turn on “Share history with providers and tools” in Globe after the current turn.";

pub(super) fn agent_detail(thread: &Thread, count: usize, groups: bool) -> Result<Reply, String> {
    if !thread.shares_history() {
        return Err(HISTORY_OFF.into());
    }
    messages(thread, count, true, groups)
}

fn messages(thread: &Thread, count: usize, agent: bool, groups: bool) -> Result<Reply, String> {
    let mut detail = Detail {
        thread: ThreadInfo::of(thread, groups),
        messages: Vec::new(),
        error: thread
            .error()
            .or_else(|| thread.save_error())
            .map(str::to_owned),
    };
    if count > 0 {
        let session = thread.transcript().read()?;
        if detail.error.is_none()
            && let Some(last) = session.turns().last()
        {
            detail.error = match &last.state {
                TurnState::Finished(Outcome::Failed { errors }) => Some(errors.join("\n")),
                _ => last.reason.clone(),
            };
        }
        // Inspect only the requested tail. Tools, internal reasoning and drafts
        // are not user or assistant messages.
        'turns: for (index, turn) in session.turns().iter().enumerate().rev() {
            let run_id = || {
                crate::thread::questions::run_at(thread.id(), index, session.turn_revision(index))
            };
            let run_id = if agent {
                Some(run_id())
            } else {
                thread.record().prompt_id(index).map(|receipt| {
                    match super::SupervisedId::from_delivery(receipt) {
                        Some(id) => id
                            .command
                            .strip_prefix(super::LOCAL_START)
                            .map(str::to_owned)
                            .unwrap_or_else(run_id),
                        None => receipt.to_owned(),
                    }
                })
            };
            let mut push = |role: &str, raw: &str| {
                let text = if agent {
                    let visible = Thread::search_text(raw, role == "user");
                    if !globe_core::portable::shareable_text(&visible) {
                        return false;
                    }
                    visible.into_owned()
                } else {
                    raw.to_owned()
                };
                detail.messages.push(Message {
                    role: role.into(),
                    text,
                    run_id: run_id.clone(),
                });
                detail.messages.len() == count
            };
            for (_, followups, item) in turn.entries().rev() {
                if let Some(ItemContent::Text(text)) = item.map(|item| &item.content)
                    && push("assistant", text)
                {
                    break 'turns;
                }
                for n in followups.rev() {
                    if push("user", &turn.followups[n].text) {
                        break 'turns;
                    }
                }
            }
            if let Some(text) = &turn.prompt
                && push("user", text)
            {
                break;
            }
        }
        detail.messages.reverse();
    }
    Ok(Reply::Show(Box::new(detail)))
}
