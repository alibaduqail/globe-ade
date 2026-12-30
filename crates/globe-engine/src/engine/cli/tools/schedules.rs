use super::super::{
    schedules::{Destination, HISTORY, Management, Run, Schedule, State, Status, Task},
    workflows::Confirmation,
};
use super::{DesktopAction, Permissions, Reply, ThreadHandle, controls, desktop, independent};
use crate::{
    engine::{Rejection, SupervisedId, serve},
    history::ScheduleReceipt,
};
use globe_core::{
    policy::{self, Capability},
    portable::shareable_text,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{os::unix::net::UnixStream, path::PathBuf, sync::Arc, time::Duration};
use uuid::Uuid;

const STALE: &str = "This schedule request needs the original live thread and local project.";
const UNKNOWN: &str = "Globe cannot confirm the schedule change. Check Scheduled tasks before requesting another change.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Environment {
    Local,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct List {
    environment_id: Option<Environment>,
    project_id: Option<String>,
    scheduled_task_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delete {
    environment_id: Option<Environment>,
    scheduled_task_id: String,
    client_request_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunNow {
    environment_id: Option<Environment>,
    task_id: String,
    client_request_id: Option<String>,
}

#[derive(PartialEq, Eq)]
struct Actor {
    project: PathBuf,
    agent: u64,
    turn: usize,
    permissions: Permissions,
}

fn caller(
    parent: &ThreadHandle,
    key: &str,
    peer: Option<&UnixStream>,
    action: Option<Management>,
) -> Result<Actor, String> {
    let engine = &parent.engine;
    let policy = policy::current();
    policy.require(Capability::Desktop)?;
    if !peer.is_some_and(serve::there)
        || !engine.service_ready(&parent.slot.space)
        || !engine
            .thread(parent.id())
            .is_some_and(|t| Arc::ptr_eq(&t.slot, &parent.slot))
    {
        return Err(STALE.into());
    }
    let project = engine
        .spaces()
        .into_iter()
        .find(|s| s.id() == parent.slot.space)
        .ok_or(STALE)?
        .root;
    if !project.is_dir() || project.canonicalize().as_ref().ok() != Some(&project) {
        return Err(STALE.into());
    }
    parent
        .read_open(|thread| {
            let record = thread.record();
            if !thread.permits_tools(key)
                || !thread.open()
                || thread.session_lost()
                || !record.session.turn_open()
                || record.board_agent().is_some()
                || record.project != project
            {
                return Err(STALE.into());
            }
            policy.check_mode(record.permissions)?;
            let running = thread.agent_modes().ok_or(STALE)?;
            policy.check_mode(running.0)?;
            engine.catalog().check_policy(thread.active_choice())?;
            if action.is_some()
                && (!independent::can_launch(thread)
                    || record.origin.is_some()
                    || thread.held()
                    || running != (record.permissions, record.interaction))
            {
                return Err(STALE.into());
            }
            if matches!(action, Some(Management::Run)) && record.permissions != Permissions::Bypass
            {
                return Err(
                    "Running a scheduled task now requires full access outside plan mode.".into(),
                );
            }
            Ok(Actor {
                project,
                agent: thread.agent().ok_or(STALE)?,
                turn: record.turn_count(),
                permissions: record.permissions,
            })
        })
        .ok_or(STALE)?
}

impl List {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let actor = caller(parent, key, peer, None)?;
        let project = &parent.slot.space;
        if self.project_id.as_ref().is_some_and(|id| id != project) {
            return Err("Only this thread’s local project is available.".into());
        }
        let tasks: Vec<_> = parent
            .engine
            .project_schedules(project, self.scheduled_task_id.as_deref())?
            .iter()
            .map(|t| summary(t, self.scheduled_task_id.is_some()))
            .collect();
        if caller(parent, key, peer, None)? != actor {
            return Err(STALE.into());
        }
        Ok(Reply::Tool(json!({"tasks":tasks})))
    }
}

impl Delete {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        Management::Delete.request(
            parent,
            key,
            peer,
            self.scheduled_task_id,
            self.client_request_id,
        )
    }
}

impl RunNow {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        Management::Run.request(parent, key, peer, self.task_id, self.client_request_id)
    }
}

fn save(
    parent: &ThreadHandle,
    id: &SupervisedId,
    result: Option<Result<Value, String>>,
) -> Result<(), String> {
    let receipt = ScheduleReceipt {
        fingerprint: id.fingerprint,
        result,
    };
    let (send, saved) = async_channel::bounded(1);
    {
        let mut inner = parent.lock();
        if inner.closed || inner.thread.held() {
            return Err(UNKNOWN.into());
        }
        let saving = inner
            .thread
            .save_schedule_receipt(&id.command, receipt)
            .ok_or(UNKNOWN)?;
        parent.wait_for(crate::engine::Reply::Save(saving, Some(send)));
    }
    saved
        .recv_blocking()
        .map_err(|_| UNKNOWN)?
        .map_err(|_| UNKNOWN.into())
}

impl Management {
    fn request(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
        task_id: String,
        request: Option<String>,
    ) -> Result<Reply, String> {
        if Uuid::try_parse(&task_id).is_err() {
            return Err("Choose a task ID from list_scheduled_tasks.".into());
        }
        let actor = caller(parent, key, peer, Some(self))?;
        let check = || {
            if caller(parent, key, peer, Some(self))? != actor {
                return Err(STALE.to_owned());
            }
            Ok(())
        };
        let operation = match self {
            Self::Delete => "delete",
            Self::Run => "run",
        };
        let automatic = format!("schedule.{}.{operation}.{task_id}", actor.turn);
        let id = controls::receipt(parent, request.as_deref(), &automatic, &(self, &task_id))?;
        let execute = || -> Result<Value, String> {
            if let Some(previous) =
                parent.read(|t| t.record().schedule_receipts.get(&id.command).cloned())
            {
                if previous.fingerprint != id.fingerprint {
                    return Err(
                        "This clientRequestId already identifies another schedule action.".into(),
                    );
                }
                return previous.result.ok_or(UNKNOWN)?;
            }
            let task = parent
                .engine
                .project_schedules(&parent.slot.space, Some(&task_id))?
                .pop()
                .ok_or("No such scheduled task in this project.")?;
            if task.in_progress() {
                return Err("Wait for the active run to finish or cancel it in Globe.".into());
            }
            let review = self.review(&task, &actor, &parent.engine.catalog())?;
            check()?;
            let reply = desktop::private(
                parent,
                key,
                peer,
                DesktopAction::Confirm(Box::new(review.clone())),
                Duration::from_secs(300),
            )?;
            if !matches!(reply, Reply::Tool(ref value) if review.accepts(value)) {
                return Err("The schedule action was not approved.".into());
            }
            check()?;
            save(parent, &id, None)?;
            let result = parent
                .engine
                .reviewed_schedule(&task, self, check)
                .and_then(|run| match run {
                    Some(run) => delivery(&task, run),
                    None => Ok(json!({"scheduledTaskId":task.id,"deleted":true})),
                });
            save(parent, &id, Some(result.clone()))?;
            result
        };
        let reply = controls::once(parent, key, &id, || execute().map_err(Rejection::Failed))?;
        check()?;
        Ok(reply)
    }

    fn action(self) -> &'static str {
        match self {
            Self::Delete => "Delete scheduled task",
            Self::Run => "Run scheduled task now",
        }
    }

    fn review(
        self,
        task: &Task,
        actor: &Actor,
        catalog: &crate::models::Catalog,
    ) -> Result<Confirmation, String> {
        let spec = &task.spec;
        let identity = format!(
            "Task: {}\nID: {}\nRevision: {}",
            spec.title, task.id, task.revision
        );
        let details = match self {
            Self::Delete => format!(
                "Remove this task and its run history. Existing conversations will remain.\n\n{identity}"
            ),
            Self::Run => {
                let target = match &spec.destination {
                    Destination::New { worktree, plan } => {
                        let folder = if *worktree {
                            "a new worktree"
                        } else {
                            "the project folder"
                        };
                        let mode = if *plan { " in plan mode" } else { "" };
                        format!("New thread{mode} in {folder}")
                    }
                    Destination::Thread { thread } => format!("Thread {thread} (queues if busy)"),
                };
                format!(
                    "Send one extra supervised prompt now. The next scheduled time stays the same. Provider charges may apply.\n\n{identity}\nDestination: {target}\nProvider: {}\nModel: {}\n\nPrompt:\n{}",
                    spec.model.provider.name(),
                    catalog.name(&spec.model),
                    spec.prompt,
                )
            }
        };
        let unsafe_format =
            |c: char| matches!(c, '\u{200b}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if actor
            .project
            .to_str()
            .is_none_or(|s| s.chars().any(|c| c.is_control() || unsafe_format(c)))
            || details.len() > 4096
            || details
                .chars()
                .any(|c| (c.is_control() && !matches!(c, '\n' | '\t')) || unsafe_format(c))
        {
            return Err("Open Scheduled tasks in Globe to review this task in full.".into());
        }
        Ok(Confirmation {
            project: actor.project.clone(),
            action: self.action().into(),
            details,
        })
    }
}

fn delivery(task: &Task, run: Run) -> Result<Value, String> {
    let error = match &run.status {
        Status::Unknown | Status::Starting => return Err(UNKNOWN.into()),
        Status::Failed(message) if shareable_text(message) => Some(message.as_str()),
        Status::Failed(_) => Some("The run failed. Check Scheduled tasks in Globe."),
        _ => None,
    };
    let thread = run.thread.filter(|_| error.is_none());
    let mut result = json!({
        "taskId":task.id, "threadId":thread, "lastRunStatus":status(Some(&run.status)),
        "lastRunQueued":run.status == Status::Queued, "lastRunError":error,
        "runCount":task.history.len() + 1,
        "nextRunAt":if error.is_none() { next(task) } else { None }
    });
    if task.history.len() == HISTORY {
        result["runCountIsLowerBound"] = json!(true);
    }
    if let Some(thread) = thread {
        result["link"] = json!(independent::link(&task.spec.project, &thread));
    }
    Ok(result)
}

fn at(ms: i64) -> Option<String> {
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|at| at.to_string())
}

fn next(task: &Task) -> Option<String> {
    match task.state {
        State::Active { next_ms } => at(next_ms),
        _ => None,
    }
}

fn status(status: Option<&Status>) -> &'static str {
    match status {
        None => "never",
        Some(Status::Completed) => "succeeded",
        Some(s) if s.active() => "running",
        Some(_) => "failed",
    }
}

impl Schedule {
    /// The task picker and the phone use the same T3 schedule shape.
    pub fn wire(&self) -> Value {
        match *self {
            Schedule::Once { at_ms } => json!({"type":"once","runAt":at(at_ms)}),
            Schedule::Interval { minutes } => {
                json!({"type":"interval","everyMs":u64::from(minutes) * 60_000})
            }
            Schedule::Fixed {
                hour,
                minute,
                weekdays,
            } => {
                let days: Vec<_> = (0..7).filter(|day| weekdays & (1 << day) != 0).collect();
                json!({"type":"fixed_time","timeOfDay":format!("{hour:02}:{minute:02}"),"weekdays":days})
            }
        }
    }
}

fn summary(task: &Task, detail: bool) -> Value {
    let spec = &task.spec;
    let schedule = spec.schedule.wire();
    let bound = match &spec.destination {
        Destination::Thread { thread } => Some(thread),
        Destination::New { .. } => None,
    };
    let last = task.history.first().map(|run| &run.status);
    let title = if shareable_text(&spec.title) {
        &spec.title
    } else {
        "Private task"
    };
    let mut row = json!({
        "scheduledTaskId":task.id,"projectId":spec.project,"title":title,
        "schedule":schedule,"enabled":matches!(task.state, State::Active { .. }),
        "boundThreadId":bound,"freshSession":false,"sendMode":"queue",
        "nextRunAt":next(task),"lastRunStatus":status(last),"lastRunQueued":last == Some(&Status::Queued),
    });
    if detail && shareable_text(&spec.prompt) {
        row["prompt"] = json!(spec.prompt);
    }
    row
}
