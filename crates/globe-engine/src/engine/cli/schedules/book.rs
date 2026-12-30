use super::*;
use std::collections::HashSet;

pub(super) enum Scope {
    // A cold host can only reconcile tasks it claimed itself. Other projects'
    // threads may be absent, which would turn their receipts into Unknown.
    Widgets(HashSet<String>),
    All,
}

pub(super) struct Book {
    root: PathBuf,
    pub(super) scope: Scope,
    pub(super) tasks: Vec<Task>,
    pub(super) sending: Option<String>,
    pub(super) observing: bool,
    pub(super) refresh: std::time::Instant,
    pub(super) zone: Option<TimeZone>,
    pub(super) closed: bool,
}

pub(in crate::engine) struct Store(pub(super) Result<Mutex<Book>, String>);

impl Store {
    pub(super) fn load(root: &Path) -> Self {
        Self(Book::open(root).map(Mutex::new))
    }
}

pub(in crate::engine::cli) fn saved(root: &Path) -> Result<Vec<Task>, String> {
    let tasks: Vec<Task> = saved_file::read_private(root, FILE, MAX_BYTES).map_err(|_| INVALID)?;
    let mut ids = HashSet::new();
    for task in &tasks {
        if task.spec.validate().is_err()
            || Uuid::try_parse(&task.id).is_err()
            || task
                .created_ms
                .is_some_and(|ms| Timestamp::from_millisecond(ms).is_err())
            || !ids.insert(&task.id)
            || task.history.len() > HISTORY
            || task
                .history
                .iter()
                .any(|run| Uuid::try_parse(&run.id).is_err())
            || task.due().is_some_and(|ms| {
                Timestamp::from_millisecond(ms).is_err()
                    || matches!(task.spec.schedule, Schedule::Once { at_ms } if at_ms != ms)
            })
        {
            return Err(INVALID.into());
        }
    }
    Ok(tasks)
}

impl Book {
    pub(super) fn open(root: &Path) -> Result<Self, String> {
        Ok(Self {
            root: root.to_owned(),
            scope: Scope::Widgets(HashSet::new()),
            tasks: saved(root)?,
            sending: None,
            observing: false,
            refresh: std::time::Instant::now(),
            zone: None,
            closed: false,
        })
    }

    pub(super) fn watches(&self, task: &Task) -> bool {
        match &self.scope {
            Scope::Widgets(ids) => ids.contains(&task.id),
            Scope::All => task.in_progress(),
        }
    }

    pub(super) fn scheduled_tasks(&self) -> &[Task] {
        match self.scope {
            Scope::Widgets(_) => &[],
            Scope::All => &self.tasks,
        }
    }

    pub(super) fn commit(&mut self, tasks: Vec<Task>) -> Result<(), String> {
        if self.closed {
            return Err(OFFLINE.into());
        }
        let bytes = serde_json::to_vec(&tasks).map_err(|_| UNSAVED)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(LIMIT.into());
        }
        let write = || -> io::Result<()> {
            use io::Write;
            let file = saved_file::prepare(&self.root, |out| out.write_all(&bytes))?;
            file.as_file().sync_all()?;
            file.persist(self.root.join(FILE))?;
            Ok(())
        };
        write().map_err(|_| UNSAVED)?;
        self.tasks = tasks;
        Ok(())
    }

    fn replace(&mut self, next: Task) -> Result<(), String> {
        let mut tasks = self.tasks.clone();
        let saved = tasks
            .iter_mut()
            .find(|task| task.id == next.id)
            .ok_or(STALE)?;
        *saved = next;
        self.commit(tasks)
    }

    pub(super) fn find(&self, id: &str, revision: u64) -> Result<Task, String> {
        self.tasks
            .iter()
            .find(|task| task.id == id && task.revision == revision)
            .cloned()
            .ok_or_else(|| STALE.to_owned())
    }

    pub(super) fn add(&mut self, id: String, spec: Spec, now: i64) -> Result<(), String> {
        spec.validate()?;
        if Uuid::try_parse(&id).is_err() {
            return Err("Use a unique task ID.".into());
        }
        if let Some(task) = self.tasks.iter().find(|task| task.id == id) {
            return if task.spec == spec {
                Ok(())
            } else {
                Err(STALE.into())
            };
        }
        let state = spec.schedule.start(now)?;
        let mut tasks = self.tasks.clone();
        tasks.push(Task {
            id,
            created_ms: Some(now),
            spec,
            state,
            revision: 1,
            history: Vec::new(),
        });
        self.commit(tasks)
    }

    pub(super) fn change(&mut self, task: Task, change: Change, now: i64) -> Result<(), String> {
        let mut task = self.find(&task.id, task.revision)?;
        task.bump()?;
        match change {
            Change::Pause if matches!(task.state, State::Active { .. }) => {
                task.state = State::Paused
            }
            Change::Resume if task.state == State::Paused => {
                task.state = task.spec.schedule.start(now)?
            }
            Change::Edit(_) | Change::Remove if task.in_progress() => {
                return Err(
                    "Wait for the current run or cancel it before editing or deleting.".into(),
                );
            }
            Change::Edit(spec) => {
                spec.validate()?;
                if task.spec.schedule != spec.schedule {
                    let state = spec.schedule.start(now)?;
                    if task.state != State::Paused {
                        task.state = state;
                    }
                }
                task.spec = spec;
            }
            Change::Remove => {
                let mut tasks = self.tasks.clone();
                tasks.retain(|item| item.id != task.id);
                return self.commit(tasks);
            }
            _ => return Err(STALE.into()),
        }
        self.replace(task)
    }

    pub(super) fn rezone(&mut self, now: i64, zone: &TimeZone) -> Result<(), String> {
        if self.zone.as_ref() == Some(zone) {
            return Ok(());
        }
        let mut changed = None;
        for (index, task) in self.tasks.iter().enumerate() {
            if let Some(due) = task.due()
                && let Some(next_ms) = task.spec.schedule.moved_slot(due, now, zone)?
            {
                let task = &mut changed.get_or_insert_with(|| self.tasks.clone())[index];
                task.state = State::Active { next_ms };
                task.bump()?;
            }
        }
        if let Some(tasks) = changed {
            self.commit(tasks)?;
        }
        self.zone = Some(zone.clone());
        Ok(())
    }

    /// Commit both the claim and the next deadline together, before any agent
    /// can see the prompt. A crash leaves an uncertain receipt, never a retry.
    pub(super) fn claim(
        &mut self,
        task: Task,
        now: i64,
        scheduled: Option<&TimeZone>,
    ) -> Result<Task, String> {
        let mut task = self.find(&task.id, task.revision)?;
        if self.sending.is_some() {
            return Err(STILL_STARTING.into());
        }
        if task.in_progress() {
            return Err("This task is still running. Open the thread or cancel the run.".into());
        }
        let due_ms = if let Some(zone) = scheduled {
            let due = task.due().filter(|due| *due <= now).ok_or(STALE)?;
            task.state = match task.spec.schedule.next_in(now, Some(due), zone)? {
                Some(next_ms) => State::Active { next_ms },
                None => State::Finished,
            };
            Some(due)
        } else {
            None
        };
        let run = Run {
            id: Uuid::new_v4().to_string(),
            started_ms: now,
            due_ms,
            thread: match &task.spec.destination {
                Destination::Thread { thread } => Some(thread.clone()),
                Destination::New { .. } => None,
            },
            status: Status::Starting,
        };
        task.bump()?;
        // Legacy tasks lack a creation date. Pin the earliest known run before history rolls off.
        task.created_ms.get_or_insert_with(|| {
            task.history
                .iter()
                .map(|run| run.started_ms)
                .filter(|ms| Timestamp::from_millisecond(*ms).is_ok())
                .fold(now, i64::min)
        });
        task.history.insert(0, run.clone());
        task.history.truncate(HISTORY);
        self.replace(task.clone())?;
        if let Scope::Widgets(ids) = &mut self.scope {
            ids.insert(task.id.clone());
        }
        self.sending = Some(run.id);
        Ok(task)
    }

    pub(super) fn record(&mut self, task_id: &str, run: Run) -> Result<(), String> {
        let Some(mut task) = self.tasks.iter().find(|task| task.id == task_id).cloned() else {
            return Ok(());
        };
        let Some(active) = task.history.first_mut() else {
            return Ok(());
        };
        if active.id != run.id || !active.status.active() || *active == run {
            return Ok(());
        }
        let pause = run.status == Status::Unknown
            || (active.due_ms.is_some()
                && active.status == Status::Starting
                && matches!(run.status, Status::Failed(_)));
        let finished = !run.status.active();
        *active = run;
        if pause && matches!(task.state, State::Active { .. }) {
            task.state = State::Paused;
            task.bump()?;
        }
        self.replace(task)?;
        if finished && let Scope::Widgets(ids) = &mut self.scope {
            ids.remove(task_id);
        }
        Ok(())
    }
}

impl Task {
    fn bump(&mut self) -> Result<(), String> {
        self.revision = self.revision.checked_add(1).ok_or(STALE)?;
        Ok(())
    }
}

impl Schedule {
    pub(super) fn start(&self, now: i64) -> Result<State, String> {
        let next_ms = self
            .next(now, None)?
            .ok_or("Choose a time in the future.")?;
        Ok(State::Active { next_ms })
    }
}
