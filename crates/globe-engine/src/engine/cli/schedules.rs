//! The local host owns the schedule and the delivery log. An occurrence is
//! durably claimed before it may enqueue a message or start an agent.
mod dispatch;
#[cfg(test)]
mod tests;
mod timing;

use super::super::{Engine, Rejection, lock};
use crate::{accounts::Provider, models::Model, saved_file};
use jiff::{Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
};
pub(super) use timing::GRACE_MS;
pub use timing::Schedule;
use uuid::Uuid;

const FILE: &str = "scheduled-tasks.json";
pub(super) const HISTORY: usize = 20;
const MAX_BYTES: u64 = 8 << 20;
const STALE: &str = "This scheduled task changed. Refresh the list before trying again.";
const OFFLINE: &str = "Open Globe ADE locally to manage scheduled tasks.";
const INVALID: &str =
    "The saved scheduled tasks could not be read. The original file was left in place.";
const UNSAVED: &str =
    "Globe could not save scheduled tasks. Check available disk space and permissions.";
const LIMIT: &str = "Scheduled tasks use too much space. Shorten a prompt or remove an old task.";
const STILL_STARTING: &str = "A scheduled prompt is being sent. Wait for the delivery receipt.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Destination {
    New { worktree: bool, plan: bool },
    Thread { thread: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub title: String,
    pub prompt: String,
    pub project: String,
    pub model: Model,
    pub destination: Destination,
    pub schedule: Schedule,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Proposal {
    pub title: String,
    pub prompt: String,
    pub once: Option<String>,
    pub every_minutes: Option<u32>,
    pub daily: Option<String>,
    pub weekdays: Option<Vec<u8>>,
}

impl Proposal {
    /// A provider can only prepare an unsaved draft for its own conversation.
    /// The native editor owns confirmation and the new schedule ID.
    pub(in crate::engine::cli) fn prepare(
        self,
        parent: &super::ThreadHandle,
    ) -> Result<Spec, String> {
        let schedule = Schedule::choose(
            self.once.as_deref(),
            self.every_minutes,
            self.daily.as_deref(),
            self.weekdays.as_deref(),
        )?;
        schedule.start(Timestamp::now().as_millisecond())?;
        let model = parent
            .read_open(|t| t.model(&parent.engine.catalog()))
            .ok_or(OFFLINE)?;
        let spec = Spec {
            title: self.title,
            prompt: self.prompt,
            project: parent.slot.space.clone(),
            model,
            destination: Destination::Thread {
                thread: parent.id().to_owned(),
            },
            schedule,
        };
        spec.target(&parent.engine)?;
        Ok(spec)
    }
}

impl Spec {
    fn validate(&self) -> Result<(), String> {
        if self.title.trim().is_empty()
            || self.title.chars().count() > 120
            || self.title.chars().any(char::is_control)
        {
            return Err("Enter a single-line task name of at most 120 characters.".into());
        }
        if self.prompt.trim().is_empty() || self.prompt.len() > 64 << 10 {
            return Err("Enter a prompt of up to 64 KiB.".into());
        }
        if Uuid::try_parse(&self.project).is_err() {
            return Err("Choose an open local project.".into());
        }
        if self.model.provider == Provider::Acp || self.model.backend.is_some() {
            return Err("Select a supervised Claude or Codex model.".into());
        }
        self.model.validate()?;
        self.schedule.validate()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum State {
    Active { next_ms: i64 },
    Paused,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Status {
    Starting,
    Queued,
    Running,
    Waiting,
    Completed,
    Failed(String),
    Stopped,
    Unknown,
}

impl Status {
    pub fn active(&self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Queued | Self::Running | Self::Waiting
        )
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Starting => "Starting",
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Waiting => "Needs attention",
            Self::Completed => "Completed",
            Self::Failed(_) => "Failed",
            Self::Stopped => "Stopped",
            Self::Unknown => "Delivery unconfirmed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub id: String,
    pub started_ms: i64,
    pub due_ms: Option<i64>,
    pub thread: Option<String>,
    pub status: Status,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_ms: Option<i64>,
    pub revision: u64,
    pub spec: Spec,
    pub state: State,
    pub history: Vec<Run>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Action {
    List,
    Create {
        id: String,
        spec: Spec,
    },
    Change {
        id: String,
        revision: u64,
        change: Change,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Change {
    Edit(Spec),
    Pause,
    Resume,
    Run,
    Cancel { run: String },
    Remove,
}

#[derive(Clone, Copy, Serialize)]
pub(super) enum Management {
    Delete,
    Run,
}

impl Task {
    pub fn change(&self, change: Change) -> Action {
        Action::Change {
            id: self.id.clone(),
            revision: self.revision,
            change,
        }
    }

    fn due(&self) -> Option<i64> {
        match self.state {
            State::Active { next_ms } => Some(next_ms),
            _ => None,
        }
    }

    pub(super) fn in_progress(&self) -> bool {
        self.history.iter().any(|run| run.status.active())
    }
}

mod book;
pub(in crate::engine) use book::Store;
pub(super) use book::saved;
use book::{Book, Scope};
use std::sync::MutexGuard;

impl Engine {
    /// Only a desktop or background host takes over saved runs and deadlines.
    pub fn enable_schedules(&self) {
        if let Ok(mut book) = self.load_schedules() {
            book.scope = Scope::All;
        }
    }

    fn load_schedules(&self) -> Result<MutexGuard<'_, Book>, String> {
        if self.0.linked.is_none()
            && let Some(root) = self
                .0
                .archive
                .as_ref()
                .and_then(|archive| archive.writable_root())
        {
            self.0.schedules.get_or_init(|| Store::load(root));
        }
        self.book()
    }

    pub(in crate::engine) fn guard_project_schedules(
        &self,
        id: &str,
    ) -> Result<impl Drop + '_, String> {
        let root = self
            .0
            .archive
            .as_ref()
            .and_then(|a| a.writable_root())
            .ok_or(OFFLINE)?;
        self.0.schedules.get_or_init(|| Store::load(root));
        let registry = self
            .schedule_store()?
            .try_lock()
            .map_err(|_| "Automation is busy. Try again.")?;
        if registry.tasks.iter().any(|t| t.spec.project == id) {
            return Err("Remove scheduled tasks for this project first.".into());
        }
        Ok(registry)
    }

    fn schedule_store(&self) -> Result<&Mutex<Book>, String> {
        self.0
            .schedules
            .get()
            .ok_or(OFFLINE)?
            .0
            .as_ref()
            .map_err(Clone::clone)
    }

    fn book(&self) -> Result<MutexGuard<'_, Book>, String> {
        Ok(lock(self.schedule_store()?))
    }

    fn managed_book(&self) -> Result<MutexGuard<'_, Book>, String> {
        let book = self.book()?;
        if book.closed || !matches!(book.scope, Scope::All) {
            return Err(OFFLINE.into());
        }
        Ok(book)
    }

    /// A provider may acknowledge after shutdown. At that point a successor
    /// owns the file and will recover any outstanding claim from its receipt.
    pub(in crate::engine) fn seal_schedules(&self) {
        if let Ok(mut book) = self.book() {
            book.closed = true;
        }
    }

    pub(super) fn schedule(&self, action: Action) -> Result<Vec<Task>, String> {
        self.schedule_at(action, Timestamp::now().as_millisecond())
    }

    pub(in crate::engine) fn project_schedules(
        &self,
        project: &str,
        task_id: Option<&str>,
    ) -> Result<Vec<Task>, String> {
        let book = self.managed_book()?;
        Ok(book
            .tasks
            .iter()
            .filter(|task| task.spec.project == project && task_id.is_none_or(|id| id == task.id))
            .cloned()
            .collect())
    }

    // A headless host may validate a saved button without taking over automatic runs.
    pub(in crate::engine) fn widget_task(
        &self,
        project: &str,
        id: &str,
    ) -> Result<Task, Rejection> {
        let book = self.load_schedules().map_err(Rejection::Failed)?;
        if book.closed {
            return Err(Rejection::RequestClosed);
        }
        let task = book
            .tasks
            .iter()
            .find(|task| task.spec.project == project && task.id == id)
            .cloned()
            .ok_or(Rejection::NotFound)?;
        if matches!(
            task.spec.destination,
            Destination::New { worktree: true, .. }
        ) {
            return Err(Rejection::NotFound);
        }
        Ok(task)
    }

    /// A phone button names an existing supervised task. An operator never
    /// supplies a prompt, model, or checkout through this route.
    pub fn run_widget_task(
        &self,
        project: &str,
        id: &str,
        current: impl FnOnce() -> bool,
    ) -> Result<Task, Rejection> {
        let task = self.widget_task(project, id)?;
        let (space, target) = task.spec.target(self).map_err(Rejection::Failed)?;
        if let Some(target) = target
            && target.read_open(|thread| {
                thread.visible_in(&space) && thread.record().side_chat_parent().is_none()
            }) != Some(true)
        {
            return Err(Rejection::NotFound);
        }
        let mut claimed = {
            let _button = self
                .widget_task_guard(project, id)
                .ok_or(Rejection::NotFound)?;
            let mut book = self.book().map_err(Rejection::Failed)?;
            if book.closed || !current() {
                return Err(Rejection::RequestClosed);
            }
            if !book.tasks.contains(&task) {
                return Err(Rejection::SettingsChanged);
            }
            book.claim(task, Timestamp::now().as_millisecond(), None)
                .map_err(Rejection::Failed)?
        };
        let run = self
            .dispatch(&claimed)
            .map_err(|_| Rejection::OutcomeUnknown)?;
        match run.status {
            Status::Unknown => Err(Rejection::OutcomeUnknown),
            Status::Stopped | Status::Failed(_) => Err(Rejection::ProviderMissing),
            _ => {
                claimed.history[0] = run;
                Ok(claimed)
            }
        }
    }

    pub(super) fn reviewed_schedule(
        &self,
        reviewed: &Task,
        action: Management,
        active: impl FnOnce() -> Result<(), String>,
    ) -> Result<Option<Run>, String> {
        if matches!(action, Management::Run) {
            reviewed.spec.target(self)?;
        }
        let mut book = self.managed_book()?;
        let task = book.find(&reviewed.id, reviewed.revision)?;
        if &task != reviewed {
            return Err(STALE.into());
        }
        active()?;
        let now = Timestamp::now().as_millisecond();
        match action {
            Management::Delete => {
                book.change(task, Change::Remove, now)?;
                Ok(None)
            }
            Management::Run => {
                let claimed = book.claim(task, now, None)?;
                drop(book);
                self.dispatch(&claimed).map(Some)
            }
        }
    }

    fn schedule_at(&self, action: Action, now: i64) -> Result<Vec<Task>, String> {
        if lock(&self.0.lists).closed {
            return Err(OFFLINE.into());
        }
        match action {
            Action::List => {}
            Action::Create { id, spec } => {
                spec.target(self)?;
                self.managed_book()?.add(id, spec, now)?;
            }
            Action::Change {
                id,
                revision,
                change,
            } => {
                let task = self.managed_book()?.find(&id, revision)?;
                match change {
                    Change::Run => {
                        let claimed = self.book()?.claim(task, now, None)?;
                        self.dispatch(&claimed)?;
                    }
                    Change::Cancel { run } => {
                        if self.book()?.sending.as_ref() == Some(&run) {
                            return Err(STILL_STARTING.into());
                        }
                        task.cancel(self, &run)?;
                        let outcome = task.observe(self);
                        self.book()?.record(&task.id, outcome)?;
                    }
                    change => {
                        match &change {
                            Change::Edit(spec) => {
                                spec.target(self)?;
                            }
                            Change::Resume => {
                                task.spec.target(self)?;
                            }
                            _ => {}
                        }
                        self.book()?.change(task, change, now)?;
                    }
                }
            }
        }
        Ok(self.managed_book()?.tasks.clone())
    }

    fn dispatch(&self, task: &Task) -> Result<Run, String> {
        let outcome = task.deliver(self);
        let mut book = self.book()?;
        book.sending = None;
        book.record(&task.id, outcome.clone())?;
        Ok(outcome)
    }

    fn advance_schedules(&self, now: i64, zone: &TimeZone) -> Result<(), String> {
        let active = {
            let book = self.book()?;
            book.tasks
                .iter()
                .filter(|task| {
                    book.watches(task)
                        && task
                            .history
                            .first()
                            .is_some_and(|run| book.sending.as_ref() != Some(&run.id))
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        for task in active {
            let outcome = task.observe(self);
            self.book()?.record(&task.id, outcome)?;
        }
        let claimed = {
            let mut book = self.book()?;
            book.rezone(now, zone)?;
            let next = book
                .scheduled_tasks()
                .iter()
                .filter(|task| task.due().is_some_and(|ms| ms <= now) && !task.in_progress())
                .min_by_key(|task| task.due())
                .cloned();
            match next {
                Some(task) if book.sending.is_none() => Some(book.claim(task, now, Some(zone))?),
                _ => None,
            }
        };
        if let Some(task) = claimed {
            self.dispatch(&task)?;
        }
        Ok(())
    }

    /// Called from the host's existing idle check. Disk writes, transcript loads
    /// and provider acknowledgements always run off that thread.
    pub fn poll_schedules(&self) -> bool {
        let Ok(store) = self.schedule_store() else {
            return false;
        };
        let Ok(mut book) = store.try_lock() else {
            return true;
        };
        if book.observing || book.sending.is_some() {
            return true;
        }
        let now = Timestamp::now().as_millisecond();
        let active = match &book.scope {
            Scope::Widgets(ids) => !ids.is_empty(),
            Scope::All => book.tasks.iter().any(Task::in_progress),
        };
        let next = book.scheduled_tasks().iter().filter_map(Task::due).min();
        let pending = active || next.is_some();
        if !pending || std::time::Instant::now() < book.refresh {
            return pending;
        }
        let zone = TimeZone::system();
        if !active && next.is_some_and(|due| due > now) && book.zone.as_ref() == Some(&zone) {
            return pending;
        }
        if self.needs_spaces() || self.loading_threads() || lock(&self.0.lists).closed {
            return pending;
        }
        book.observing = true;
        drop(book);
        let engine = self.clone();
        thread::spawn(move || {
            let result = engine.advance_schedules(now, &zone);
            if let Ok(mut book) = engine.book() {
                book.observing = false;
                book.refresh = std::time::Instant::now()
                    + std::time::Duration::from_secs(if result.is_ok() { 1 } else { 30 });
            }
            if let Err(error) = result {
                eprintln!("Globe scheduled task: {error}");
            }
        });
        true
    }
}
