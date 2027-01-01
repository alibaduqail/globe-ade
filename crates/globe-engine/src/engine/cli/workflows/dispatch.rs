use super::super::{Accepted, Pending, RunStatus, UNKNOWN, accepted, wait};
use super::machine::STALE;
use super::{
    Book, Definition, Engine, Entry, Interrupt, PROJECT, Phase, Registry, Step, StepStatus,
    definition::TEXT_LIMIT, lanes::UNCONFIRMED, lock, machine::done, returns::parse_json,
    store::FULL,
};
use crate::{
    engine::{Rejection, Space, SupervisedAction, SupervisedId, SupervisedLaunch, ThreadHandle},
    history::{Visibility, WorkspaceChoice},
    models::{Catalog, Model},
    thread::Thread,
};
use globe_core::{
    runtime::InteractionMode,
    session::{ItemContent, Outcome, TurnState},
};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const UNCERTAIN: &str =
    "Globe cannot confirm delivery. Check the agent thread. Resume only rechecks its receipt.";
const TIMEOUT: &str = "The agent exceeded its time limit. Resume to retry this step.";
const CONTINUED: &str = "The thread to continue is closed, archived, in another project or no longer supervised on the provider that answered it. Resume to check it again.";
pub(super) const CONCURRENT: usize = 4;

struct Delivery {
    id: SupervisedId,
    text: String,
    title: String,
    model: Option<Model>,
    interaction: InteractionMode,
    workspace: WorkspaceChoice,
    deadline: Option<i64>,
    continues: Option<Result<Continued, String>>,
}

// The thread of an earlier step and the receipt that proves the step ran there.
#[derive(Clone)]
struct Continued {
    thread: String,
    command: String,
}

struct Target {
    handle: ThreadHandle,
    model: Model,
    command: String,
}

// A linear run, or the view of one lane of a group.
struct Job {
    run: Entry,
    plan: Definition,
    lane: Option<Lanes>,
}

// The run that owns the lane and the plan of the whole run.
struct Lanes {
    index: usize,
    root: Entry,
    plan: Definition,
}

enum Work {
    Run(Box<Job>),
    Lanes {
        run_id: String,
        lanes: Vec<usize>,
        plan: Definition,
    },
}

// A lane is saved as its whole run, compared by the revision the job read.
// A commit settles the book, so read back what was saved before going on.
fn save(
    store: &Mutex<Registry>,
    run: &mut Entry,
    lane: &mut Option<Lanes>,
    now: Timestamp,
) -> Result<bool, String> {
    let Some(lane) = lane else {
        return lock(store).replace(run, None, now);
    };
    if lane.root.lanes.is_empty() {
        return Ok(false);
    }
    let mut root = lane.root.clone();
    root.fold(lane.index, run.clone());
    root.settle_group(&lane.plan, now);
    let mut registry = lock(store);
    if !registry.replace(&mut root, Some(lane.index), now)? {
        return Ok(false);
    }
    lane.root = registry
        .book
        .runs
        .iter()
        .find(|saved| saved.run_id == root.run_id)
        .ok_or(STALE)?
        .clone();
    drop(registry);
    if !lane.root.lanes.is_empty() {
        *run = lane.root.lane_view(&lane.plan, lane.index)?.0;
    }
    Ok(true)
}

impl Entry {
    fn command(&self, name: &str, attempts: u32) -> String {
        format!("orbit.workflow.{}.{name}.{attempts}", self.run_id)
    }

    // Only a completed agent step of this run can be continued.
    fn continued(&self, earlier: &str) -> Result<Continued, String> {
        self.steps
            .iter()
            .find(|s| {
                s.name == earlier
                    && s.kind == "agent"
                    && s.status == StepStatus::Completed
                    && !s.skipped
            })
            .and_then(|step| {
                Some(Continued {
                    thread: step.thread_id.clone()?,
                    command: self.command(earlier, step.attempts),
                })
            })
            .ok_or_else(|| CONTINUED.into())
    }

    fn delivery(&self, definition: &Definition) -> Result<Delivery, String> {
        let current = self.steps.last().ok_or(UNCERTAIN)?;
        let Some(Step::Agent {
            name,
            brief,
            title,
            provider,
            model,
            plan,
            worktree,
            timeout_seconds,
            thread,
            ..
        }) = definition.steps.get(self.steps.len() - 1)
        else {
            return Err(UNCERTAIN.into());
        };
        let project = self.project.clone().ok_or(PROJECT)?;
        let text = self.text(brief)?;
        let key = format!("{}.{}.{}", self.run_id, name, current.attempts);
        let id = SupervisedId {
            launched_by: None,
            project,
            command: self.command(name, current.attempts),
            message: Some(format!("orbit.workflow.message.{key}")),
            fingerprint: Sha256::digest(text.as_bytes()).into(),
            launch: thread.is_none(),
            images: Vec::new(),
        };
        let started = current
            .started_at
            .parse::<Timestamp>()
            .map_err(|_| UNCERTAIN)?;
        Ok(Delivery {
            id,
            text,
            title: title
                .as_ref()
                .map(|text| self.text(text))
                .transpose()?
                .unwrap_or_else(|| format!("{} · {name}", self.workflow))
                .chars()
                .take(120)
                .collect(),
            model: provider.model(model.clone()),
            interaction: if *plan {
                InteractionMode::Plan
            } else {
                InteractionMode::Default
            },
            workspace: if *worktree {
                WorkspaceChoice::NewWorktree
            } else {
                WorkspaceChoice::Project
            },
            deadline: timeout_seconds
                .map(|seconds| started.as_millisecond() + i64::from(seconds) * 1000),
            continues: thread.as_deref().map(|earlier| self.continued(earlier)),
        })
    }

    fn due(&self, enabled: bool) -> Option<i64> {
        match self.phase {
            Phase::Group => (0..self.lanes.len())
                .filter_map(|lane| self.lane_due(lane, enabled))
                .min(),
            Phase::Agent { stop: Some(_), .. } => Some(0),
            Phase::Agent { .. } | Phase::Ready if enabled => Some(0),
            Phase::Sleep { until } | Phase::Retry { until } if enabled => Some(until),
            Phase::Ask { until, .. } | Phase::Wait { until, .. } if enabled => until,
            _ => None,
        }
    }

    fn interrupted(&mut self, def: &Definition, now: Timestamp, uncertain: bool) -> bool {
        match &self.phase {
            Phase::Agent {
                stop: Some(Interrupt::Cancel(reason)),
                ..
            } => {
                let reason = if uncertain {
                    format!("{reason} {UNCONFIRMED}")
                } else {
                    reason.clone()
                };
                self.cancelled(reason, now);
            }
            Phase::Agent {
                stop: Some(Interrupt::Timeout),
                ..
            } => {
                if uncertain {
                    self.fail(UNCERTAIN, true, now);
                } else {
                    self.agent_failed(def, TIMEOUT, now);
                }
            }
            _ => return false,
        }
        true
    }
}

impl Definition {
    fn agent_value(&self, index: usize, reply: String) -> Result<Value, String> {
        let Some(Step::Agent {
            name,
            returns,
            json,
            catch,
            ..
        }) = self.steps.get(index)
        else {
            return Err(UNCERTAIN.into());
        };
        let value = match returns {
            Some(shape) => shape.parse(&reply)?,
            None if *json => parse_json(&reply)?,
            None => Value::String(reply),
        };
        let value = if *catch { done(value) } else { value };
        if let Some(program) = &self.program {
            program.check_output(name, &value).map_err(|error| {
                format!("The final agent reply does not match returns. {error}")
            })?;
        }
        Ok(value)
    }
}

impl Registry {
    // A decision can arrive during a transcript read. Only the revision the
    // observer read may accept its result or authorize a new delivery.
    fn replace(
        &mut self,
        entry: &mut Entry,
        lane: Option<usize>,
        now: Timestamp,
    ) -> Result<bool, String> {
        let Some(index) = self
            .book
            .runs
            .iter()
            .position(|saved| saved.run_id == entry.run_id && saved.revision == entry.revision)
        else {
            return Ok(false);
        };
        if self.closed
            || !self
                .book
                .in_scope(&self.book.runs[index], self.hook_project.as_deref())
            || self.book.runs[index].due(self.book.enabled).is_none()
        {
            return Ok(false);
        }
        entry.touch(now)?;
        let mut next = self.book.clone();
        next.runs[index] = entry.clone();
        let stopping = entry.stopping() || self.book.runs[index].stopping();
        if let Err(error) = self.commit(next, now, stopping) {
            if stopping || error != FULL {
                return Err(error);
            }
            let mut recovery = self.book.clone();
            let plan = recovery.run_plan(&recovery.runs[index]).ok();
            let prior = &mut recovery.runs[index];
            // Once sent, the only safe recovery is to read the same receipt.
            prior.halt(plan.as_ref(), lane, FULL, now)?;
            prior.touch(now)?;
            self.commit(recovery, now, true)?;
            return Ok(false);
        }
        Ok(true)
    }
}

impl Book {
    pub(super) fn in_scope(&self, run: &Entry, project: Option<&str>) -> bool {
        let Some(project) = project else {
            return true;
        };
        // Child definitions cannot invoke further children. Pure children
        // inherit their parent's trigger even though they have no project.
        let root = match &run.parent_run_id {
            Some(id) => self.runs.iter().find(|parent| parent.run_id == *id),
            None => Some(run),
        };
        root.is_some_and(|r| r.project.as_deref() == Some(project) && r.has_project_trigger())
    }

    fn due(&self, project: Option<&str>) -> Option<i64> {
        self.runs
            .iter()
            .filter(|run| self.in_scope(run, project))
            .filter_map(|run| run.due(self.enabled))
            .chain(self.timer_due().filter(|_| project.is_none()))
            .chain(self.next_admission(project).map(|_| 0))
            .chain(self.next_resume(project).map(|(due, _)| due))
            .chain(self.next_end(project))
            .min()
    }
}

impl Engine {
    pub fn poll_workflows(&self) -> bool {
        let Ok(store) = self.workflow_store() else {
            return false;
        };
        let Ok(mut state) = store.try_lock() else {
            return true;
        };
        if state.closed {
            return false;
        }
        let now = Timestamp::now();
        let tracker = state.book.look_due(state.hook_project.as_deref(), now);
        if !state.reading_tracker
            && tracker.is_some_and(|due| due <= now.as_millisecond())
            && !self.needs_spaces()
            && !self.loading_threads()
        {
            // A tracker can wait on a network or a login. Keep advancing
            // workflows without waiting for that response. settle_look
            // rechecks the grant and revision before committing the result.
            state.reading_tracker = true;
            let engine = self.clone();
            thread::spawn(move || {
                let result = engine.look_for_openings(now);
                if let Ok(store) = engine.workflow_store() {
                    lock(store).reading_tracker = false;
                }
                if let Err(error) = result {
                    eprintln!("Globe workflow: {error}");
                }
            });
        }
        if state.busy {
            return true;
        }
        let Some(due) = state.book.due(state.hook_project.as_deref()) else {
            return state.reading_tracker || tracker.is_some();
        };
        let zone_changed = state.hook_project.is_none()
            && state.book.timer_due().is_some()
            && state.timer_zone.as_ref() != Some(&TimeZone::system());
        if (now.as_millisecond() < due && !zone_changed)
            || Instant::now() < state.refresh
            || self.needs_spaces()
            || self.loading_threads()
        {
            return true;
        }
        state.busy = true;
        drop(state);
        let engine = self.clone();
        thread::spawn(move || {
            let result = engine.advance_workflows(now);
            if let Ok(store) = engine.workflow_store() {
                let mut state = lock(store);
                state.busy = false;
                state.refresh =
                    Instant::now() + Duration::from_secs(if result.is_ok() { 1 } else { 30 });
            }
            if let Err(error) = result {
                eprintln!("Globe workflow: {error}");
            }
        });
        true
    }

    pub(super) fn advance_workflows(&self, now: Timestamp) -> Result<(), String> {
        let store = self.workflow_store()?;
        let due = |ms: Option<i64>| ms.is_some_and(|ms| ms <= now.as_millisecond());
        let work = {
            let mut registry = lock(store);
            if registry.closed {
                return Ok(());
            }
            if registry.hook_project.is_none() {
                registry.fire_timer(now, &TimeZone::system())?;
            }
            registry.admit(now)?;
            registry.resume_due(now)?;
            registry.end_due(now)?;
            let project = registry.hook_project.as_deref();
            let book = &registry.book;
            let active: usize = book
                .runs
                .iter()
                .filter(|r| book.in_scope(r, project))
                .map(Entry::agents_in_flight)
                .sum();
            // One prompt goes out per pass, oldest run first, lane or not.
            let mut launch = active < CONCURRENT;
            let mut work = Vec::new();
            for run in book
                .runs
                .iter()
                .rev()
                .filter(|r| book.in_scope(r, project) && due(r.due(book.enabled)))
            {
                let plan = book.run_plan(run)?;
                if run.lanes.is_empty() {
                    if matches!(run.phase, Phase::Ready) {
                        if !launch {
                            continue;
                        }
                        launch = false;
                    }
                    work.push(Work::Run(Box::new(Job {
                        run: run.clone(),
                        plan,
                        lane: None,
                    })));
                    continue;
                }
                let mut lanes = Vec::new();
                for (index, lane) in run.lanes.iter().enumerate() {
                    if !due(run.lane_due(index, book.enabled)) {
                        continue;
                    }
                    if lane.sends() {
                        if !launch {
                            continue;
                        }
                        launch = false;
                    }
                    lanes.push(index);
                }
                work.push(Work::Lanes {
                    run_id: run.run_id.clone(),
                    lanes,
                    plan,
                });
            }
            work
        };
        for item in work {
            match item {
                Work::Run(mut job) => {
                    self.run_job(store, &mut job, now)?;
                }
                Work::Lanes {
                    run_id,
                    lanes,
                    plan,
                } => {
                    for index in lanes {
                        // Each lane starts from what the one before it saved.
                        let root = {
                            let registry = lock(store);
                            let enabled = registry.book.enabled;
                            registry
                                .book
                                .runs
                                .iter()
                                .find(|r| r.run_id == run_id)
                                .filter(|r| due(r.lane_due(index, enabled)))
                                .cloned()
                        };
                        let Some(root) = root else {
                            continue;
                        };
                        let (run, view_plan) = root.lane_view(&plan, index)?;
                        let mut job = Job {
                            run,
                            plan: view_plan,
                            lane: Some(Lanes {
                                index,
                                root,
                                plan: plan.clone(),
                            }),
                        };
                        // A refused save means the run changed. Leave its other lanes.
                        if !self.run_job(store, &mut job, now)? {
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    // False when the run changed since the job read it.
    fn run_job(
        &self,
        store: &Mutex<Registry>,
        job: &mut Job,
        now: Timestamp,
    ) -> Result<bool, String> {
        let Job {
            run,
            plan: definition,
            lane,
        } = job;
        match &run.phase {
            Phase::Retry { .. } => run.retry_step(definition, now)?,
            Phase::Sleep { .. } => {
                run.complete(None, now);
                run.advance(definition, now);
            }
            Phase::Ask { .. } | Phase::Wait { .. } => {
                run.unanswered(definition, "Timed out.".into(), now);
            }
            Phase::Ready => return self.launch_step(store, run, definition, lane, now),
            Phase::Agent { .. } => {
                if !self.observe_workflow(store, run, definition, lane, now)? {
                    return Ok(true);
                }
            }
            _ => return Ok(true),
        }
        save(store, run, lane, now)
    }

    fn launch_step(
        &self,
        store: &Mutex<Registry>,
        run: &mut Entry,
        definition: &Definition,
        lane: &mut Option<Lanes>,
        now: Timestamp,
    ) -> Result<bool, String> {
        let delivery = run.delivery(definition)?;
        let spaces = self.spaces();
        let Some(space) = spaces
            .iter()
            .find(|space| space.id() == delivery.id.project)
            .filter(|space| {
                self.service_ready(&delivery.id.project)
                    && space.root.is_dir()
                    && space.root.canonicalize().as_ref().ok() == Some(&space.root)
            })
        else {
            run.agent_failed(definition, PROJECT, now);
            return save(store, run, lane, now);
        };
        // A continued thread is checked here and again under its
        // lock as the prompt goes out. A refusal sent nothing.
        let target = match delivery
            .continues
            .clone()
            .map(|found| found.and_then(|found| self.continuation(space, found)))
            .transpose()
        {
            Ok(target) => target,
            Err(error) => {
                run.agent_failed(definition, &error, now);
                return save(store, run, lane, now);
            }
        };
        let model = match &target {
            Some(target) => target.model.clone(),
            None => delivery.model.unwrap_or_else(|| space.model.clone()),
        };
        // Both the project model and interpolated prompt can change
        // between an approved start and a later agent step.
        if run.actor.is_some()
            && let Err(error) = super::Request::check_launch(&model, &delivery.text)
        {
            run.agent_failed(definition, &error, now);
            return save(store, run, lane, now);
        }
        run.phase = Phase::Agent {
            waiting: false,
            stop: None,
        };
        run.steps.last_mut().expect("agent step").started_at = now.to_string();
        // From this commit onward a crash permits reconciliation
        // only. A missing receipt never authorizes another send.
        if !save(store, run, lane, now)? {
            return Ok(false);
        }
        let pending = match &target {
            Some(target) => {
                target
                    .handle
                    .act_supervised(space, &delivery.id, Vec::new(), |thread, catalog| {
                        if continuable(thread, catalog, &target.command, space)? != target.model {
                            return Err(Rejection::SettingsChanged);
                        }
                        Ok(SupervisedAction::Send {
                            text: &delivery.text,
                            model: target.model.clone(),
                        })
                    })
            }
            None => self.launch_supervised(
                &delivery.id,
                SupervisedLaunch {
                    text: &delivery.text,
                    title: &delivery.title,
                    group: None,
                    model,
                    interaction: delivery.interaction,
                    workspace: delivery.workspace,
                },
                Vec::new(),
            ),
        };
        lock(store).pending.insert(delivery.id.command, pending);
        Ok(true)
    }

    fn continuation(&self, space: &Space, found: Continued) -> Result<Target, String> {
        let handle = self
            .thread(&found.thread)
            .filter(|handle| handle.slot.space == space.id())
            .ok_or(CONTINUED)?;
        let _ = handle.opened().recv_blocking();
        let model = handle
            .read_open(|thread| continuable(thread, &self.catalog(), &found.command, space).ok())
            .flatten()
            .ok_or(CONTINUED)?;
        Ok(Target {
            handle,
            model,
            command: found.command,
        })
    }

    fn workflow_acknowledgement(&self, delivery: &Delivery) -> Result<Option<String>, String> {
        let id = &delivery.id;
        let store = self.workflow_store()?;
        let pending: Option<Pending> = lock(store).pending.remove(&id.command);
        let pending = pending
            .or_else(|| self.supervised_outcome(id))
            .ok_or(UNKNOWN)?;
        if pending.is_empty() && !pending.is_closed() {
            lock(store).pending.insert(id.command.clone(), pending);
            return Ok(None);
        }
        match (accepted(pending)?, &delivery.continues) {
            (Accepted::ThreadStarted(id), None) => Ok(Some(id)),
            (Accepted::Started, Some(Ok(found))) => Ok(Some(found.thread.clone())),
            _ => Err(UNKNOWN.into()),
        }
    }

    fn observe_workflow(
        &self,
        store: &Mutex<Registry>,
        run: &mut Entry,
        definition: &Definition,
        lane: &mut Option<Lanes>,
        now: Timestamp,
    ) -> Result<bool, String> {
        let delivery = run.delivery(definition)?;
        let step = run.steps.last_mut().expect("agent step");
        let first = step.thread_id.is_none();
        if first {
            match self.workflow_acknowledgement(&delivery) {
                Ok(None) => return Ok(false),
                Ok(Some(thread)) => step.thread_id = Some(thread),
                Err(error) => {
                    let uncertain = error == UNKNOWN;
                    if !run.interrupted(definition, now, uncertain) {
                        if uncertain {
                            run.fail(UNCERTAIN, true, now);
                        } else {
                            run.agent_failed(definition, &error, now);
                        }
                    }
                    return Ok(true);
                }
            }
        }
        let key = delivery.id.encode().map_err(|_| UNCERTAIN)?;
        let observation = step
            .thread_id
            .as_ref()
            .and_then(|thread| self.thread(thread))
            .and_then(|handle| {
                if handle.slot.space != delivery.id.project {
                    return None;
                }
                let _ = handle.opened().recv_blocking();
                handle
                    .read_open(|thread| {
                        let record = thread.record();
                        if !record.opened() {
                            return None;
                        }
                        let turn = record.deliveries.iter().find(|d| d.id == key)?.turn?;
                        let submitted = record.session.turns().get(turn)?;
                        let live = !matches!(submitted.state, TurnState::Finished(_));
                        let outcome = match submitted.state {
                            TurnState::Finished(Outcome::Completed) => {
                                (thread.saving_reply() != Some(turn)).then(|| {
                                    let reply = submitted.items.iter().rev().find_map(|item| {
                                        if let ItemContent::Text(text) = &item.content {
                                            Some(text.clone())
                                        } else {
                                            None
                                        }
                                    });
                                    (RunStatus::Completed, reply)
                                })
                            }
                            _ => wait::outcome(thread, &key)
                                .map(|result| (result.status, result.error)),
                        };
                        Some((turn, live, thread.stopping(), outcome))
                    })
                    .flatten()
                    .map(|state| (handle, state))
            });
        let Some((handle, (turn, live, stopping, outcome))) = observation else {
            if !run.interrupted(definition, now, true) {
                run.fail(UNCERTAIN, true, now);
            }
            return Ok(true);
        };
        let Phase::Agent { stop, .. } = &mut run.phase else {
            return Ok(false);
        };
        if live
            && stop.is_none()
            && delivery
                .deadline
                .is_some_and(|ms| now.as_millisecond() >= ms)
        {
            *stop = Some(Interrupt::Timeout);
            if !save(store, run, lane, now)? {
                return Ok(false);
            }
        }
        if matches!(run.phase, Phase::Agent { stop: Some(_), .. }) {
            if !live {
                run.interrupted(definition, now, false);
                return Ok(true);
            }
            if !stopping {
                // The numbered turn is checked under the engine lock, so a
                // user's follow-up can never become the target of this stop.
                let _ = accepted(self.stop(&Uuid::new_v4().to_string(), handle.id(), turn));
            }
            return Ok(first);
        }
        let Phase::Agent { waiting, .. } = &mut run.phase else {
            return Ok(false);
        };
        let Some((status, text)) = outcome else {
            return Ok(std::mem::replace(waiting, false) || first);
        };
        match status {
            RunStatus::Waiting => return Ok(!std::mem::replace(waiting, true) || first),
            RunStatus::Stopped | RunStatus::Failed => {
                run.agent_failed(
                    definition,
                    text.as_deref().unwrap_or("The agent stopped."),
                    now,
                );
            }
            RunStatus::Completed => {
                let reply = text
                    .unwrap_or_else(|| "Child task completed without an assistant result.".into());
                if reply.len() > TEXT_LIMIT {
                    run.agent_failed(
                        definition,
                        "The agent reply exceeds 64 KiB. Open its thread to read the result.",
                        now,
                    );
                } else {
                    match definition.agent_value(run.steps.len() - 1, reply) {
                        Ok(value) => {
                            run.complete(Some(value), now);
                            run.advance(definition, now);
                        }
                        Err(reason) => run.agent_failed(definition, &reason, now),
                    }
                }
            }
        }
        Ok(true)
    }
}

// The thread must still hold the receipt of the earlier step, and the next
// prompt must go, under manual approval, to the provider that answered it.
fn continuable(
    thread: &Thread,
    catalog: &Catalog,
    command: &str,
    space: &Space,
) -> Result<Model, Rejection> {
    let record = thread.record();
    let project = space.id();
    let answered = record
        .deliveries
        .iter()
        .find_map(|delivery| {
            let id = SupervisedId::from_delivery(&delivery.id)?;
            (id.command == command && id.project == project && id.launched_by.is_none())
                .then_some(delivery.turn?)
        })
        .and_then(|turn| record.sources.get(&turn))
        .filter(|source| source.external_author.is_none());
    let Some(answered) = answered else {
        return Err(Rejection::NotFound);
    };
    if !record.opened() || record.project != space.root || record.visibility == Visibility::Archived
    {
        return Err(Rejection::NotFound);
    }
    let model = thread.model(catalog);
    if !thread.supervised()
        || !answered.model.same_provider(&model)
        || !answered.model.same_provider(thread.choice())
    {
        return Err(Rejection::SettingsChanged);
    }
    Ok(model)
}
