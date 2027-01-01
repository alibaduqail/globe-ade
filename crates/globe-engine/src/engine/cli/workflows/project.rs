use super::{
    Book, Change, Definition, Engine, Entry, OFFLINE, Registry, StartScope, Status, Step,
    StepRecord, agent, lock, run::mcp_kind,
};
use crate::engine::{Rejection, Space};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use globe_core::{git::Stop, portable::shareable_text};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const START_PREFIX: &str = "trigger:mcp:";

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProjectQuery {
    List {
        status: Option<Status>,
        limit: Option<usize>,
        before: Option<Uuid>,
    },
    Read {
        run_id: Uuid,
    },
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProjectControl {
    Start {
        #[serde(deserialize_with = "agent::id")]
        workflow: String,
        #[serde(default = "agent::empty_input")]
        input: Value,
        #[serde(deserialize_with = "agent::id")]
        idempotency_key: String,
    },
    Cancel {
        run_id: Uuid,
        reason: Option<String>,
    },
    Signal {
        run_id: Uuid,
        wait: String,
        value: Value,
        signal_id: Option<String>,
    },
}

fn visible(entry: &Entry, project: &str) -> bool {
    entry.actor.is_none() && entry.project.as_deref() == Some(project)
}

impl Step {
    pub(super) fn allows_project_control(&self) -> bool {
        matches!(
            self,
            Self::Wait { channel: None, .. }
                | Self::Sleep { .. }
                | Self::Value { .. }
                | Self::Control { .. }
                | Self::Stop { .. }
        )
    }
}

impl Definition {
    pub(super) fn allows_project_cleanup(&self) -> bool {
        self.on_end().is_none_or(Step::allows_project_control)
    }

    pub(super) fn allows_project_start(&self) -> bool {
        !self.has_input_loops()
            && self
                .program
                .as_ref()
                .is_none_or(|p| p.retries.is_empty() && p.resume_after.is_empty())
            && self.declared_schedules().is_empty()
            && self.openings().is_empty()
            && self.allows_project_cleanup()
            && self.steps.iter().all(Step::allows_project_control)
    }
}

impl Entry {
    pub(super) fn is_project_start(&self) -> bool {
        self.key
            .as_deref()
            .is_some_and(|key| key.starts_with(START_PREFIX))
    }

    pub(super) fn has_project_trigger(&self) -> bool {
        self.is_project_start()
            || self
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("trigger:hook:"))
    }
}

impl Registry {
    fn start_project_workflow(
        &mut self,
        project: &str,
        workflow: &str,
        input: Value,
        idempotency_key: &str,
        current: impl FnOnce() -> bool,
    ) -> Result<Value, Rejection> {
        if self
            .hook_project
            .as_deref()
            .is_some_and(|scope| scope != project)
        {
            return Err(Rejection::NotFound);
        }
        let invalid = || Rejection::Invalid("Invalid workflow start.");
        if !agent::valid_start_key(idempotency_key) || !shareable_text(workflow) {
            return Err(invalid());
        }
        // The reserved namespace isolates owner and thread keys. Keep the
        // original receipt with its run even when a newer version is installed.
        let key = format!(
            "{START_PREFIX}{project}:{}",
            URL_SAFE_NO_PAD.encode(Sha256::digest(idempotency_key.as_bytes()))
        );
        let book = &self.book;
        if let Some(run) = book.runs.iter().find(|run| {
            visible(run, project) && run.workflow == workflow && run.key.as_ref() == Some(&key)
        }) {
            if run.input != input {
                return Err(invalid());
            }
            return Ok(detail(book, run));
        }
        book.can_start().map_err(|_| invalid())?;
        let def = book.definition(workflow, None).map_err(|_| invalid())?;
        if !def.allows_project_start()
            || book
                .hooks
                .iter()
                .any(|r| r.hook.workflow == workflow && r.hook.version == def.version)
            || book
                .timers()
                .any(|t| t.workflow == workflow && t.version == def.version)
        {
            return Err(invalid());
        }
        let entry = Entry::new(
            book,
            def,
            StartScope::Project(Some(project.to_owned())),
            Some(key),
            None,
            input,
            Timestamp::now(),
        )
        .map_err(|_| invalid())?;
        let mut next = book.clone();
        next.runs.insert(0, entry);
        self.checkpoint(next, false, current)
            .map_err(|_| Rejection::CouldNotSave)?;
        Ok(detail(&self.book, &self.book.runs[0]))
    }
}

impl Engine {
    pub fn can_control_project_workflows(&self, project: &str) -> bool {
        // Outside operators run at approval-required. They may control
        // owner work only when this is also the administrator's ceiling.
        self.0.linked.is_none()
            && self
                .0
                .workflows
                .get()
                .is_some_and(|store| store.project_controls && store.registry.is_ok())
            && self.service_ready(project)
    }

    pub(super) fn current_workflow_project(
        &self,
        space: &Space,
        project: &str,
        stop: &Stop,
    ) -> bool {
        !stop.stopped()
            && self.can_control_project_workflows(project)
            && self
                .spaces()
                .iter()
                .filter(|s| s.id() == project)
                .eq([space])
    }

    pub fn control_project_workflow(
        &self,
        space: &Space,
        action: ProjectControl,
        stop: &Stop,
    ) -> Result<Value, Rejection> {
        let project = space.id();
        let mut registry = lock(self.workflow_store().map_err(Rejection::Failed)?);
        let current = || self.current_workflow_project(space, &project, stop);
        if registry.closed || !current() {
            return Err(Rejection::NotFound);
        }
        let book = &registry.book;
        let find = |run_id: Uuid| {
            let id = run_id.to_string();
            book.runs
                .iter()
                .position(|entry| {
                    visible(entry, &project)
                        && entry.parent_run_id.is_none()
                        && entry.run_id == id
                        && book.in_scope(entry, registry.hook_project.as_deref())
                })
                .ok_or(Rejection::NotFound)
        };
        let now = Timestamp::now();
        match action {
            ProjectControl::Start {
                workflow,
                input,
                idempotency_key,
            } => registry.start_project_workflow(
                &project,
                &workflow,
                input,
                &idempotency_key,
                current,
            ),
            ProjectControl::Signal {
                run_id,
                wait,
                value,
                signal_id,
            } => {
                let index = find(run_id)?;
                if !shareable_text(&wait) {
                    return Err(Rejection::Invalid("Invalid workflow wait."));
                }
                let Some(next) = book
                    .with_project_signal(index, wait, value, signal_id, now)
                    .map_err(|_| Rejection::Invalid("Invalid workflow signal."))?
                else {
                    return Ok(json!({"delivery":"delivered","alreadyDelivered":true}));
                };
                registry
                    .checkpoint(next, false, current)
                    .map_err(|_| Rejection::CouldNotSave)?;
                Ok(json!({"delivery":"delivered"}))
            }
            ProjectControl::Cancel { run_id, reason } => {
                let index = find(run_id)?;
                let run = &book.runs[index];
                if !run.phase.status().ended() {
                    if run.stops_on_host() {
                        return Err(Rejection::Invalid("Stop the active step on the host."));
                    }
                    if !book
                        .definition(&run.workflow, Some(run.version))
                        .is_ok_and(Definition::allows_project_cleanup)
                    {
                        return Err(Rejection::Invalid(
                            "Cancel this run on the host to run its cleanup.",
                        ));
                    }
                    let mut next = book.clone();
                    next.apply_change(index, Change::Cancel { reason }, now)
                        .map_err(|_| Rejection::Invalid("Invalid workflow cancellation."))?;
                    registry
                        .checkpoint(next, true, current)
                        .map_err(|_| Rejection::CouldNotSave)?;
                }
                ProjectQuery::Read { run_id }
                    .inspect(&registry.book, &project)
                    .ok_or(Rejection::NotFound)
            }
        }
    }

    pub fn project_workflows(
        &self,
        project: &str,
        query: ProjectQuery,
    ) -> Result<Option<Value>, String> {
        if !self.service_ready(project) || self.0.linked.is_some() {
            return Ok(None);
        }
        if self.0.workflows.get().is_some() {
            let registry = lock(self.workflow_store()?);
            if registry.closed {
                return Err(OFFLINE.into());
            }
            return Ok(query.inspect(&registry.book, project));
        }
        // A read-only controller has no workflow worker. Installing a store
        // here would let the host's next poll dispatch pending steps.
        let root = self.0.archive.as_ref().ok_or(OFFLINE)?.root();
        Ok(query.inspect(&Book::open(root)?, project))
    }
}

impl ProjectQuery {
    fn inspect(self, book: &Book, project: &str) -> Option<Value> {
        let mut visible = book.runs.iter().filter(|entry| visible(entry, project));
        match self {
            Self::List {
                status,
                limit,
                before,
            } => {
                let paged = limit.is_some() || before.is_some();
                if let Some(id) = before {
                    let cursor = id.to_string();
                    visible.find(|entry| entry.run_id == cursor)?;
                }
                let mut rows = visible.filter(|entry| match status {
                    Some(status) => entry.status() == status,
                    None => {
                        !paged
                            || entry.parent_run_id.is_some()
                            || entry.phase.status() != Status::Skipped
                    }
                });
                let runs: Vec<_> = rows
                    .by_ref()
                    .take(limit.unwrap_or(500))
                    .map(|entry| {
                        let mut run = metadata(book, entry);
                        let progress = entry.progress();
                        if let Some(step) = progress.step {
                            run["progress"] = json!({
                                "done":progress.done,"failed":progress.failed,
                                "step":{"name":name(&step.name),"kind":mcp_kind(&step.kind),
                                    "status":step.status,"startedAt":step.started_at}
                            });
                        }
                        run
                    })
                    .collect();
                let mut page = json!({"runs":runs});
                if paged {
                    page["more"] = json!(rows.next().is_some());
                }
                Some(page)
            }
            Self::Read { run_id } => {
                let id = run_id.to_string();
                let entry = visible.find(|entry| entry.run_id == id)?;
                Some(detail(book, entry))
            }
        }
    }
}

fn detail(book: &Book, entry: &Entry) -> Value {
    let steps: Vec<_> = entry
        .journal()
        .filter(|step| step.visible())
        .map(step_metadata)
        .collect();
    json!({"run":metadata(book, entry),"steps":steps})
}

fn name(id: &str) -> &str {
    if shareable_text(id) { id } else { "[withheld]" }
}

fn step_metadata(step: &StepRecord) -> Value {
    let ended = step
        .ended_at
        .as_deref()
        .and_then(|value| value.parse::<Timestamp>().ok());
    json!({
        "name":name(&step.name),"kind":mcp_kind(&step.kind),"status":step.status,
        "attempts":step.attempts,"startedAt":step.started_at,"endedAt":ended.map(|t| t.to_string()),
        "detail":null,"result":null,"said":null,"threadId":null,"environmentId":null
    })
}

// Even summary titles and details can interpolate inputs, agent replies or
// webhook data. Project only static identifiers and execution metadata.
fn metadata(book: &Book, entry: &Entry) -> Value {
    let status = entry.status();
    let workflow = name(&entry.workflow);
    json!({
        "runId":entry.run_id,"workflow":workflow,"version":entry.version,"title":workflow,
        "status":status,"detail":null,"result":null,"pauses":entry.pauses,
        "retired":book.definition(&entry.workflow,Some(entry.version)).is_err(),"resumesAt":null,
        "parentRunId":null,"parentStep":null,
        "startedAt":entry.started_at,"updatedAt":entry.updated_at,"endedAt":status.ended().then_some(&entry.updated_at)
    })
}
