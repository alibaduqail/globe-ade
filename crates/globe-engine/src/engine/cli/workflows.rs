//! The profile owner checkpoints workflow progress. Reading a profile offline
//! never claims a step or starts an agent.
mod agent;
mod author;
mod children;
mod definition;
mod dispatch;
mod ending;
mod hooks;
mod issues;
mod lanes;
mod machine;
mod pools;
mod project;
mod retry;
mod returns;
mod run;
mod shared;
mod signals;
mod source;
mod store;
#[cfg(test)]
mod tests;
mod timers;

use super::super::{Engine, lock};
use super::ProjectRef;
use agent::Actor;
pub use agent::{Confirmation, Request};
pub use author::{ProjectAuthor, ProjectDrafts};
pub use definition::{Choice, Definition, Driver, SOURCE_LIMIT, Step};
use globe_core::{
    policy::{self, Policy},
    runtime::Permissions,
};
pub use hooks::{Hook, HookChange, HookPath, WEBHOOK_BODY_LIMIT, WebhookError, WebhookRequest};
use jiff::Timestamp;
use machine::StartScope;
pub use project::{ProjectControl, ProjectQuery};
pub use returns::Returns;
pub use run::{
    Detail, Failure, Progress, Prompt, Question, QuestionLink, Run, Status, StepRecord, StepStatus,
};
use run::{Entry, Interrupt, Phase};
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use shared::Stored;
pub use signals::{Address, Delivery, SignalResult};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};
pub(in crate::engine) use store::Store;
use store::{Book, Registry};
pub use timers::{ScheduleRequest, Timer, TimerChange};
use uuid::Uuid;

const OFFLINE: &str = "Open Globe ADE locally to change workflows.";
const DISABLED: &str = "Enable workflows to start or continue a run.";
const PROJECT: &str = "Choose an open local project for the agent steps.";
const MAX_RUNS: usize = 256;
const MAX_ACTIVE: usize = 16;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Action {
    List,
    Define {
        source: String,
    },
    Get {
        name: String,
        version: Option<u32>,
    },
    Delete {
        name: String,
        version: u32,
    },
    Enable(bool),
    Store {
        prefix: String,
    },
    Put {
        key: String,
        value: Value,
        revision: Option<u64>,
    },
    Remove {
        key: String,
        revision: Option<u64>,
    },
    Send {
        address: Address,
        id: Option<String>,
        value: Value,
    },
    CreateHook {
        workflow: String,
        version: Option<u32>,
        project: String,
        name: String,
    },
    Hook {
        id: String,
        revision: u64,
        change: HookChange,
    },
    Hooks {
        id: Option<String>,
    },
    Schedule(ScheduleRequest),
    Timer {
        id: String,
        revision: u64,
        change: TimerChange,
    },
    Start {
        workflow: String,
        version: Option<u32>,
        project: Option<String>,
        input: Value,
        key: Option<String>,
        subject: Option<String>,
    },
    Show {
        run_id: String,
    },
    Change {
        run_id: String,
        revision: u64,
        change: Change,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Change {
    Deliver {
        name: String,
        value: Value,
    },
    Signal {
        name: String,
        choice: String,
        reason: Option<String>,
    },
    Withdraw {
        name: String,
        reason: Option<String>,
    },
    Resume,
    Retry,
    Cancel {
        reason: Option<String>,
    },
    Forget,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub name: String,
    pub version: u32,
    pub steps: usize,
    pub agents: usize,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub enabled: bool,
    pub workflows: Vec<Summary>,
    pub runs: Vec<Run>,
    pub definition: Option<Definition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Definition>,
    pub questions: Vec<Question>,
    pub detail: Option<Detail>,
    pub signal: Option<SignalResult>,
    pub store_revision: u64,
    pub store_size: usize,
    pub entries: Vec<Stored>,
    #[serde(default)]
    pub timers: Vec<Timer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<Hook>,
}

pub(super) fn saved(root: &Path, action: Action) -> Result<Box<Snapshot>, String> {
    Book::open(root)?.read(&action)
}

impl Book {
    fn can_start(&self) -> Result<(), String> {
        if !self.enabled {
            return Err(DISABLED.into());
        }
        if self.runs.len() >= MAX_RUNS {
            return Err("Remove a finished run to make room in workflow history.".into());
        }
        if self
            .runs
            .iter()
            .filter(|run| !run.phase.status().ended())
            .count()
            >= MAX_ACTIVE
        {
            return Err("Finish or cancel an active run before starting another.".into());
        }
        Ok(())
    }
}

pub(super) fn runtime_ceiling(policy: &Policy) -> Option<Permissions> {
    [
        Permissions::Bypass,
        Permissions::Auto,
        Permissions::Edits,
        Permissions::Manual,
    ]
    .into_iter()
    .find(|&mode| policy.check_mode(mode).is_ok())
}

impl Engine {
    fn workflow_project(
        &self,
        agents: usize,
        project: Option<String>,
    ) -> Result<Option<String>, String> {
        if agents == 0 {
            return Ok(None);
        }
        self.ready_workflow_project(project.ok_or(PROJECT)?)
            .map(Some)
    }

    fn ready_workflow_project(&self, target: String) -> Result<String, String> {
        let reference = if let Ok(id) = Uuid::try_parse(&target) {
            ProjectRef::Id(id.to_string())
        } else {
            ProjectRef::Path(PathBuf::from(target))
        };
        let id = reference.resolve(&self.spaces())?.id();
        if !self.service_ready(&id) {
            return Err(PROJECT.into());
        }
        Ok(id)
    }

    pub fn enable_workflows(&self) {
        self.load_workflows(None, policy::current());
    }

    #[cfg(feature = "test-support")]
    pub fn enable_workflows_with_policy(&self, policy: &Policy) {
        self.load_workflows(None, policy);
    }

    pub fn enable_workflow_hooks(&self, project: &str) {
        self.load_workflows(Some(project.to_owned()), policy::current());
    }

    fn load_workflows(&self, project: Option<String>, policy: &Policy) {
        if self.0.linked.is_none()
            && let Some(root) = self
                .0
                .archive
                .as_ref()
                .and_then(|archive| archive.writable_root())
        {
            self.0
                .workflows
                .get_or_init(|| Store::load(root, project.clone(), policy));
            if let Ok(store) = self.workflow_store() {
                let mut registry = lock(store);
                // A desktop or background host retains its full automation scope.
                if registry.hook_project.is_some() {
                    registry.hook_project = project;
                }
            }
        }
    }

    pub(in crate::engine) fn guard_project_workflows(
        &self,
        id: &str,
    ) -> Result<impl Drop + '_, String> {
        let root = self
            .0
            .archive
            .as_ref()
            .and_then(|a| a.writable_root())
            .ok_or(OFFLINE)?;
        self.0
            .workflows
            .get_or_init(|| Store::load(root, None, policy::current()));
        let registry = self
            .workflow_store()?
            .try_lock()
            .map_err(|_| "Automation is busy. Try again.")?;
        if registry
            .book
            .runs
            .iter()
            .any(|run| run.project.as_deref() == Some(id) && !run.phase.status().ended())
            || registry
                .book
                .timers()
                .any(|t| t.project.as_deref() == Some(id))
            || registry.book.hooks.iter().any(|h| h.hook.project == id)
        {
            return Err("Finish active workflows and remove workflow schedules and hooks for this project first.".into());
        }
        Ok(registry)
    }

    fn workflow_store(&self) -> Result<&Mutex<Registry>, String> {
        self.0
            .workflows
            .get()
            .ok_or(OFFLINE)?
            .registry
            .as_ref()
            .map_err(Clone::clone)
    }

    pub(super) fn workflow(&self, action: Action) -> Result<Box<Snapshot>, String> {
        self.workflow_at(action, Timestamp::now())
    }

    fn workflow_at(&self, action: Action, now: Timestamp) -> Result<Box<Snapshot>, String> {
        let mut registry = lock(self.workflow_store()?);
        if registry.closed || lock(&self.0.lists).closed {
            return Err(OFFLINE.into());
        }
        if matches!(
            action,
            Action::List | Action::Get { .. } | Action::Show { .. } | Action::Store { .. }
        ) {
            return registry.book.read(&action);
        }
        if let Action::Hooks { id } = &action {
            return registry
                .book
                .expose_hooks(id.as_deref(), registry.hook_project.as_deref());
        }
        if let Some(project) = registry.hook_project.as_deref() {
            match &action {
                Action::Define { .. } | Action::Delete { .. } => {}
                Action::Hook { id, .. }
                    if registry
                        .book
                        .hooks
                        .iter()
                        .any(|h| h.hook.id == *id && h.hook.project == project) => {}
                Action::CreateHook {
                    project: target, ..
                } if self.ready_workflow_project(target.clone())? == project => {}
                Action::Change { run_id, .. }
                    if registry.book.runs.iter().any(|r| {
                        r.run_id == *run_id && registry.book.in_scope(r, Some(project))
                    }) => {}
                _ => return Err(OFFLINE.into()),
            }
        }
        let mut selected = None;
        let mut signal = None;
        let editing_store = matches!(action, Action::Put { .. } | Action::Remove { .. });
        let cleanup = matches!(
            action,
            Action::Delete { .. }
                | Action::Remove { .. }
                | Action::Enable(_)
                | Action::Hook {
                    change: HookChange::Remove | HookChange::Pause,
                    ..
                }
                | Action::Timer {
                    change: TimerChange::Pause | TimerChange::Remove,
                    ..
                }
                | Action::Change {
                    change: Change::Cancel { .. } | Change::Withdraw { .. } | Change::Forget,
                    ..
                }
        );
        let mut next = registry.book.clone();
        match action {
            Action::Define { source } => next.define(Definition::parse(&source)?)?,
            Action::Enable(enabled) => {
                if enabled && !next.enabled {
                    next.skip_disabled_slots(now)?;
                    next.skip_disabled_openings(now);
                }
                next.enabled = enabled;
            }
            Action::CreateHook {
                workflow,
                version,
                project,
                name,
            } => next.create_hook(self, workflow, version, project, name)?,
            Action::Hook {
                id,
                revision,
                change,
            } => next.change_hook(self, &id, revision, change)?,
            Action::Schedule(spec) => next.schedule(self, spec, now)?,
            Action::Timer {
                id,
                revision,
                change,
            } => next.change_timer(&id, revision, change, now)?,
            Action::Put {
                key,
                value,
                revision,
            } => next.shared.update(None, key, Some(value), revision)?,
            Action::Remove { key, revision } => next.shared.update(None, key, None, revision)?,
            Action::Send { address, id, value } => {
                signal = Some(next.send(None, address, id, value, now)?);
            }
            Action::Delete { name, version } => {
                next.definition(&name, Some(version))?;
                if next
                    .definitions
                    .iter()
                    .any(|def| def.calls().any(|(child, v)| child == name && v == version))
                {
                    return Err(
                        "Another definition invokes this version. Remove that definition first."
                            .into(),
                    );
                }
                if next
                    .timers()
                    .any(|timer| timer.workflow == name && timer.version == version)
                {
                    return Err("Remove the schedule for this version before deleting it.".into());
                }
                if next
                    .hooks
                    .iter()
                    .any(|item| item.hook.workflow == name && item.hook.version == version)
                {
                    return Err("Remove the webhook for this version before deleting it.".into());
                }
                if next.has_pending_signals(&name, now)
                    && !next
                        .definitions
                        .iter()
                        .any(|d| d.name == name && d.version != version)
                {
                    return Err("This workflow has buffered signals. Consume them or let them expire before deleting its last definition.".into());
                }
                if next.runs.iter().any(|run| {
                    run.workflow == name && run.version == version && !run.phase.status().ended()
                }) {
                    return Err("A run still uses this version. Finish or cancel it first.".into());
                }
                if next
                    .runs
                    .iter()
                    .any(|run| run.workflow == name && run.version == version && run.cleanup_owed())
                {
                    return Err("A cancelled run still needs this version for its onEnd cleanup. Delete it after the cleanup works or makes its last try.".into());
                }
                next.definitions
                    .retain(|d| d.name != name || d.version != version);
            }
            Action::Start {
                workflow,
                version,
                project,
                input,
                key,
                subject,
            } => {
                if key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("trigger:") || key.starts_with("invoke:"))
                {
                    return Err(
                        "The key prefixes trigger: and invoke: are reserved for automatic runs."
                            .into(),
                    );
                }
                if let Some(run) = next.runs.iter().find(|run| {
                    run.actor.is_none()
                        && key.is_some()
                        && run.workflow == workflow
                        && run.key == key
                }) {
                    return next.read(&Action::Show {
                        run_id: run.run_id.clone(),
                    });
                }
                next.can_start()?;
                let definition = next.definition(&workflow, version)?;
                let project = self.workflow_project(next.agent_count(definition), project)?;
                let entry = Entry::new(
                    &next,
                    definition,
                    StartScope::Approved(project),
                    key,
                    subject,
                    input,
                    now,
                )?;
                selected = Some(entry.run_id.clone());
                next.runs.insert(0, entry);
            }
            Action::Change {
                run_id,
                revision,
                change,
            } => {
                let index = next
                    .runs
                    .iter()
                    .position(|run| run.run_id == run_id && run.revision == revision)
                    .ok_or(machine::STALE)?;
                let run = &next.runs[index];
                if matches!(change, Change::Forget) && run.phase.status().ended() {
                    if run.cleanup_owed() {
                        return Err(
                            "Remove this run after its onEnd cleanup works or makes its last try."
                                .into(),
                        );
                    }
                    if next.runs.iter().any(|parent| {
                        matches!(parent.phase, Phase::Child { .. })
                            && parent.steps.last().and_then(|s| s.child_run_id.as_ref())
                                == Some(&run_id)
                    }) {
                        return Err("Wait for the parent workflow to collect this result.".into());
                    }
                    next.runs.remove(index);
                } else {
                    if !next.enabled && !matches!(change, Change::Cancel { .. }) {
                        return Err(DISABLED.into());
                    }
                    next.apply_change(index, change, now)?;
                    selected = Some(run_id);
                }
            }
            Action::List
            | Action::Get { .. }
            | Action::Show { .. }
            | Action::Store { .. }
            | Action::Hooks { .. } => {
                unreachable!()
            }
        }
        registry.commit(next, now, cleanup)?;
        if editing_store {
            return Ok(registry.book.stored(""));
        }
        match selected {
            Some(run_id) => registry.book.read(&Action::Show { run_id }),
            None => {
                let mut snapshot = registry.book.snapshot();
                snapshot.signal = signal;
                Ok(snapshot)
            }
        }
    }

    pub(in crate::engine) fn seal_workflows(&self) {
        if let Ok(registry) = self.workflow_store() {
            lock(registry).closed = true;
        }
    }
}
