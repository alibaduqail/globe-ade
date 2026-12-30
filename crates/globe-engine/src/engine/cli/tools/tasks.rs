use super::{
    Engine, Model, Permissions, Provider, Reply, ThreadHandle, Visibility, driver, independent,
    is_plan, lock, output,
};
use crate::{
    engine::{
        Settings,
        cli::{self, ThreadInfo},
    },
    history::{Delegation, Delivered, Parent, WorkspaceChoice},
    thread::{State, Thread},
};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub(super) const MAX_ACTIVE: usize = 8;
const UNAVAILABLE: &str = "No such delegated task in this thread.";

#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Isolation {
    #[default]
    Shared,
    Worktree,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    #[serde(alias = "auto")]
    Async,
    Wait,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Target {
    pub driver_kind: Option<String>,
    pub model: Option<String>,
    pub provider_instance_id: Option<String>,
    pub effort: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DelegationRequest {
    pub task: String,
    pub client_request_id: Option<String>,
    pub title: Option<String>,
    #[serde(default)]
    pub isolation: Isolation,
    #[serde(default)]
    pub mode: Mode,
    pub target: Option<Target>,
    pub timeout_ms: Option<u64>,
}

impl Target {
    fn resolve(self, current: Model, engine: &Engine) -> Result<(Model, Option<String>), String> {
        let provider = match self.driver_kind.as_deref() {
            None => current.provider,
            Some("claude" | "claudeCode" | "claude-code") => Provider::Claude,
            Some("codex") => Provider::Codex,
            Some("acp") => Provider::Acp,
            _ => return Err("Choose a driver returned by orchestrator_capabilities.".into()),
        };
        let backend = match self.provider_instance_id.as_deref() {
            Some("claudeAgent") if provider == Provider::Claude => None,
            Some("codex") if provider == Provider::Codex => None,
            _ => self.provider_instance_id.or_else(|| {
                (provider == current.provider)
                    .then(|| current.backend.clone())
                    .flatten()
            }),
        };
        let id = self.model.or_else(|| {
            (current.provider == provider && current.backend == backend)
                .then_some(current.id)
                .flatten()
        });
        let model = Model {
            provider,
            id,
            backend,
        };
        model.validate()?;
        if model.backend.is_some()
            && !engine
                .catalog()
                .groups()
                .iter()
                .any(|group| group.provider == provider && group.backend == model.backend)
        {
            return Err(format!("Unknown {} provider instance.", driver(provider)));
        }
        Ok((model, self.effort))
    }
}

impl DelegationRequest {
    fn retry_key(&self, parent: &str) -> Result<Option<(String, String)>, String> {
        let Some(key) = &self.client_request_id else {
            return Ok(None);
        };
        if key.trim().is_empty() || key.len() > 256 || key.chars().any(char::is_control) {
            return Err("Use a client request ID between 1 and 256 bytes.".into());
        }
        let namespace = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, parent.as_bytes());
        let key = uuid::Uuid::new_v5(&namespace, key.as_bytes());
        let input = serde_json::to_vec(&(&self.task, &self.title, self.isolation, &self.target))
            .map_err(|_| "Could not identify the delegation.")?;
        let digest = uuid::Uuid::new_v5(&key, &input);
        Ok(Some((
            format!("task:{key}:"),
            format!("task:{key}:{digest}"),
        )))
    }

    pub(in crate::engine::cli) fn start(
        self,
        parent: &ThreadHandle,
        change: &str,
        key: Option<&str>,
    ) -> Result<Reply, String> {
        if self.task.trim().is_empty() || self.task.len() > 256 << 10 {
            return Err("Provide a task of up to 256 KiB.".into());
        }
        if self.title.as_deref().is_some_and(|t| {
            t.trim().is_empty() || t.chars().count() > 120 || t.chars().any(char::is_control)
        }) {
            return Err("Use a single-line task title of at most 120 characters.".into());
        }
        let engine = &parent.engine;
        // A person can delegate directly from the CLI without giving the
        // parent's agent access to that task or any other conversation.
        if key.is_some() {
            independent::require_history(parent)?;
        }
        // Count and insert on this parent atomically. Provider startup and
        // completion can then proceed in parallel for all of its children.
        let reservation = lock(&parent.slot.starting_child);
        let retry = self.retry_key(parent.id())?;
        if let Some((prefix, expected)) = &retry {
            for handle in handles(parent) {
                let previous = handle.read(|t| {
                    t.record()
                        .delegation()
                        .filter(|d| d.run_id.starts_with(prefix))
                        .map(|d| {
                            (
                                d.run_id == *expected,
                                key.is_none() || shared_with(t, parent),
                            )
                        })
                });
                if let Some((matches, visible)) = previous {
                    drop(reservation);
                    if !visible {
                        return Err(UNAVAILABLE.into());
                    }
                    if !matches {
                        return Err(
                            "This client request ID already started a different task.".into()
                        );
                    }
                    return if self.mode == Mode::Wait && key.is_some() {
                        wait(
                            parent,
                            handle.id(),
                            self.timeout_ms.unwrap_or(45_000).min(45_000),
                        )
                    } else {
                        Ok(Reply::changed(handle.id().to_owned(), "existing"))
                    };
                }
            }
        }
        if handles(parent)
            .filter(|h| h.read(Thread::at_work))
            .take(MAX_ACTIVE)
            .count()
            >= MAX_ACTIVE
        {
            return Err(format!(
                "Wait for one of the {MAX_ACTIVE} active tasks before starting another."
            ));
        }
        let (current, checkout, root, history_off) = parent.read(|t| {
            if !t.open()
                || t.record().unsent()
                || t.record().board_agent().is_some()
                || t.record().repository_fork().is_some()
                || t.record().delegation().is_some()
                || is_plan(t)
                || key.is_some_and(|key| !t.permits_tools(key))
            {
                return Err("Choose an active parent thread outside plan mode.");
            }
            let checkout = t.target();
            if t.record().worktree().is_some() && checkout.is_none() {
                return Err("The parent checkout is unavailable.");
            }
            Ok((
                t.active_choice().clone(),
                checkout,
                t.record().project.clone(),
                !t.shares_history(),
            ))
        })?;
        if !root.is_dir() || root.canonicalize().as_ref().ok() != Some(&root) {
            return Err("The project folder is missing or has moved.".into());
        }
        let (model, effort) = match self.target {
            Some(target) => target.resolve(current, engine)?,
            None => (current, None),
        };
        let settings = Settings {
            model,
            effort,
            permissions: Permissions::Manual,
        };
        let mut id = String::new();
        let started = engine.start_with(
            change,
            &parent.slot.space,
            &self.task,
            &[],
            settings,
            |record| {
                id = record.id.clone();
                record.history_off = history_off;
                let mut shared_root = None;
                match (self.isolation, checkout) {
                    (Isolation::Shared, None) => record.workspace_choice = WorkspaceChoice::Project,
                    (Isolation::Shared, Some(target)) => {
                        shared_root = Some(target.root);
                        *record = record.clone().in_worktree(target.tree);
                    }
                    (Isolation::Worktree, checkout) => {
                        record.workspace_choice = WorkspaceChoice::NewWorktree;
                        record.worktree_base = Some(
                            checkout.map_or_else(|| "HEAD".to_owned(), |target| target.tree.branch),
                        );
                    }
                }
                record.parent = Some(Parent {
                    thread: parent.slot.id.clone(),
                    turn: 0,
                    first: id.clone(),
                    side_chat: None,
                    side_context: None,
                    delegation: Some(Delegation {
                        run_id: retry.map_or_else(|| change.to_owned(), |(_, run)| run),
                        shared_root,
                    }),
                });
                if let Some(title) = self.title {
                    record.title = title;
                }
                if key.is_none() && self.mode == Mode::Wait {
                    Delivered::Prompt
                } else {
                    Delivered::Thread
                }
            },
        );
        drop(reservation);
        cli::accepted(started)?;
        let handle = if key.is_some() {
            child(parent, &id)?
        } else {
            engine.thread(&id).ok_or(UNAVAILABLE)?
        };
        if !parent.track_task(&handle, key) {
            let _ = cancel(&handle);
            return Err(format!(
                "The parent stopped during launch. Check task {id}."
            ));
        }
        if self.mode == Mode::Wait && key.is_some() {
            wait(parent, &id, self.timeout_ms.unwrap_or(45_000).min(45_000))
        } else {
            Ok(Reply::changed(id, "started"))
        }
    }
}

pub(super) fn shared_with(thread: &Thread, parent: &ThreadHandle) -> bool {
    thread.shares_history()
        && thread.record().delegated_by() == Some(parent.id())
        && thread.record().visibility != Visibility::Archived
}

fn handles(parent: &ThreadHandle) -> impl Iterator<Item = ThreadHandle> + '_ {
    let engine = &parent.engine;
    engine
        .slots()
        .into_iter()
        .filter(|s| s.space == parent.slot.space && s.id != parent.slot.id)
        .map(|slot| engine.handle(slot))
        .filter(|h| h.read(|t| t.record().delegated_by() == Some(parent.id())))
}

pub(super) fn children(parent: &ThreadHandle) -> Vec<ThreadInfo> {
    if independent::require_history(parent).is_err() {
        return Vec::new();
    }
    handles(parent)
        .filter_map(|h| {
            h.read(|t| {
                if !shared_with(t, parent) {
                    return None;
                }
                ThreadInfo::listed(t, false, parent.engine.thread_groups_enabled())
            })
        })
        .collect()
}

pub(super) fn child(parent: &ThreadHandle, id: &str) -> Result<ThreadHandle, String> {
    independent::require_history(parent)?;
    parent
        .engine
        .thread(id)
        .filter(|h| h.slot.space == parent.slot.space && h.slot.id != parent.slot.id)
        .filter(|h| h.read_open(|t| shared_with(t, parent)) == Some(true))
        .ok_or_else(|| UNAVAILABLE.into())
}

pub(super) fn read(parent: &ThreadHandle, id: &str, limit: usize) -> Result<Reply, String> {
    let handle = child(parent, id)?;
    if limit > 0 {
        let _ = handle.opened().recv_blocking();
    }
    parent.read_task(&handle, |thread| {
        if !shared_with(thread, parent) {
            return Err(UNAVAILABLE.into());
        }
        output::agent_detail(thread, limit, parent.engine.thread_groups_enabled())
            .map(|detail| (detail, limit > 0))
    })
}

pub(super) fn wait(parent: &ThreadHandle, id: &str, ms: u64) -> Result<Reply, String> {
    let handle = child(parent, id)?;
    let expired = wait_while(&handle, ms, |t| t.at_work() && t.state() != State::Waiting)?;
    let reply = read(parent, id, 2)?;
    if expired
        && let Reply::Show(detail) = &reply
        && handle.read(|t| t.at_work() && t.state() != State::Waiting)
    {
        return Ok(Reply::Tool(serde_json::json!({
            "taskId":id,"threadId":id,"status":detail.thread.status,
            "thread":detail.thread,"messages":detail.messages,"error":detail.error,
            "waitTimedOut":true,"next":"The task is still running. Continue other work or end this turn. Completion wakes this thread."
        })));
    }
    Ok(reply)
}

pub(super) fn wait_while(
    handle: &ThreadHandle,
    ms: u64,
    busy: impl Fn(&Thread) -> bool,
) -> Result<bool, String> {
    let pushes = handle.watch(None).ok_or(UNAVAILABLE)?.pushes;
    let done = async {
        while handle.read(&busy) {
            if pushes.recv().await.is_err() {
                break;
            }
        }
    };
    let expired = block_on(
        async {
            done.await;
            false
        }
        .or(async {
            Timer::after(Duration::from_millis(ms)).await;
            true
        }),
    );
    Ok(expired)
}

pub(super) fn cancel(handle: &ThreadHandle) -> Result<(), String> {
    handle.client(|inner, _| {
        if inner.closed || !inner.thread.at_work() {
            return Err("This task has already stopped.".into());
        }
        inner
            .thread
            .stop()
            .map_err(|_| "This task is no longer running.".into())
    })
}
