use super::definition::{MAX_STEPS, identifier, label};
use super::*;
use crate::saved_file;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io::{self, Write},
    sync::Mutex,
    time::Instant,
};

pub(super) const FILE: &str = "workflows.json";
pub(super) const LIMIT: usize = 16 << 20;
// Keep room for every active run's cancellation and status even if the
// next checkpoint would fill the file with a large rendered result.
const RESERVED: usize = MAX_ACTIVE * (64 << 10);
const INVALID: &str = "Globe could not read the saved workflows. The original file is unchanged.";
const UNSAVED: &str = "Globe could not save workflows. Check disk space and permissions.";
pub(super) const FULL: &str = "Workflow history is full. Remove old definitions or finished runs.";
const MISSING: &str = "This workflow version is unavailable. Refresh the list.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Book {
    schema: u8,
    pub(super) enabled: bool,
    pub(super) definitions: Vec<Definition>,
    pub(super) runs: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) receipts: Vec<signals::Receipt>,
    #[serde(default)]
    pub(super) shared: shared::Shared,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) triggers: Vec<timers::Trigger>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) removed_timers: BTreeSet<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) hooks: Vec<hooks::Registration>,
}

pub(in crate::engine) struct Store {
    pub(super) registry: Result<Mutex<Registry>, String>,
    pub(super) project_controls: bool,
}

pub(super) struct Registry {
    root: PathBuf,
    pub(super) book: Book,
    pub(super) hook_project: Option<String>,
    pub(super) closed: bool,
    pub(super) busy: bool,
    pub(super) reading_tracker: bool,
    pub(super) refresh: Instant,
    pub(super) timer_zone: Option<jiff::tz::TimeZone>,
    pub(super) pending: HashMap<String, crate::engine::Pending>,
}

impl Store {
    pub(super) fn load(root: &Path, hook_project: Option<String>, policy: &Policy) -> Self {
        use globe_core::policy::Capability;
        Self {
            project_controls: runtime_ceiling(policy) == Some(Permissions::Manual)
                && policy.allows(Capability::McpGateway)
                && policy.allows(Capability::Remote),
            registry: Book::open(root).map(|book| {
                Mutex::new(Registry {
                    root: root.to_owned(),
                    hook_project,
                    book,
                    closed: false,
                    busy: false,
                    reading_tracker: false,
                    refresh: Instant::now(),
                    timer_zone: None,
                    pending: HashMap::new(),
                })
            }),
        }
    }
}

impl Registry {
    pub(super) fn commit(
        &mut self,
        next: Book,
        now: Timestamp,
        cleanup: bool,
    ) -> Result<(), String> {
        if self.closed {
            return Err(OFFLINE.into());
        }
        self.save(next, now, cleanup)?;
        // This change is saved. If a waiting run can't go on now, the next
        // poll tries again and reports the error.
        let _ = self.admit(now);
        Ok(())
    }

    pub(super) fn save(
        &mut self,
        mut next: Book,
        now: Timestamp,
        cleanup: bool,
    ) -> Result<(), String> {
        // Cancelling or freeing space must still work when an onEnd store
        // write would overflow the journal. Only those owner operations may
        // consume the reserve. Keep their pre-settlement state for recovery.
        let fallback = (cleanup && next.definitions.iter().any(|def| def.on_end().is_some()))
            .then(|| next.clone());
        next.settle(now, self.hook_project.as_deref(), true)?;
        next.number_places();
        match (self.checkpoint(next, cleanup, || true), fallback) {
            (Err(error), Some(mut deferred)) if error == FULL => {
                deferred.settle(now, self.hook_project.as_deref(), false)?;
                deferred.number_places();
                self.checkpoint(deferred, true, || true)
            }
            (result, _) => result,
        }
    }

    // An outside control changes only a root that needs no child or store
    // settlement. It must not advance unrelated runs in the same profile.
    pub(super) fn checkpoint(
        &mut self,
        mut next: Book,
        cleanup: bool,
        current: impl FnOnce() -> bool,
    ) -> Result<(), String> {
        if self.closed {
            return Err(OFFLINE.into());
        }
        // Outside controls save without settling, and can end a run too.
        next.begin_ends();
        for run in &mut next.runs {
            if run.phase.status().ended() {
                run.expanded = None;
            }
        }
        let bytes = serde_json::to_vec(&next).map_err(|_| UNSAVED)?;
        if bytes.len() > LIMIT || (!cleanup && bytes.len() > LIMIT - RESERVED) {
            return Err(FULL.into());
        }
        let write = || -> io::Result<()> {
            let file = saved_file::prepare(&self.root, |out| out.write_all(&bytes))?;
            file.as_file().sync_all()?;
            if !current() {
                return Err(io::Error::other(OFFLINE));
            }
            file.persist(self.root.join(FILE))?;
            Ok(())
        };
        write().map_err(|_| UNSAVED)?;
        self.book = next;
        Ok(())
    }
}

impl Default for Book {
    fn default() -> Self {
        Self::empty()
    }
}

impl Book {
    pub(super) fn empty() -> Self {
        Self {
            schema: 1,
            enabled: true,
            definitions: Vec::new(),
            runs: Vec::new(),
            receipts: Vec::new(),
            shared: shared::Shared::default(),
            triggers: Vec::new(),
            removed_timers: BTreeSet::new(),
            hooks: Vec::new(),
        }
    }

    pub(super) fn open(root: &Path) -> Result<Self, String> {
        let mut book: Self =
            saved_file::read_private(root, FILE, LIMIT as u64).map_err(|_| INVALID)?;
        let mut versions = HashSet::new();
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        if book.schema != 1
            || book.definitions.len() > 128
            || book.runs.len() > MAX_RUNS
            || !book.signals_valid()
            || !book.shared.valid()
            || !book.timers_valid()
            || !book.hooks_valid()
            || book
                .runs
                .iter()
                .filter(|r| !r.phase.status().ended())
                .count()
                > MAX_ACTIVE
            || book.definitions.iter().any(|def| {
                def.validate().is_err()
                    || book.children(def).is_err()
                    || !versions.insert((&def.name, def.version))
            })
            || book.runs.iter().any(|run| {
                !ids.insert(&run.run_id)
                    || run
                        .key
                        .as_ref()
                        .is_some_and(|key| !keys.insert((&run.actor, &run.workflow, key)))
                    || !machine::valid_run_input(run.key.as_deref(), &run.input)
            })
        {
            return Err(INVALID.into());
        }
        for index in 0..book.runs.len() {
            let run = &book.runs[index];
            let definition = book.definition(&run.workflow, Some(run.version)).ok();
            let expanded = match definition {
                Some(def) => {
                    if def.requires_loop_review()
                        && (run.parent_run_id.is_some()
                            || !run.key.as_deref().is_some_and(agent::valid_start_key))
                    {
                        return Err(INVALID.into());
                    }
                    def.expand_loops(&book, &run.input, run.actor.as_ref())
                        .map_err(|_| INVALID)?
                }
                None => None,
            };
            let plan = expanded.as_deref().or(definition);
            if !run.valid_checkpoint(&book, plan) || !book.valid_links(run, plan) {
                return Err(INVALID.into());
            }
            if !run.phase.status().ended() {
                book.runs[index].expanded = expanded;
            }
        }
        if !book.places_valid() {
            return Err(INVALID.into());
        }
        book.recover_removed_timers();
        Ok(book)
    }

    pub(super) fn definition(
        &self,
        name: &str,
        version: Option<u32>,
    ) -> Result<&Definition, String> {
        self.definitions
            .iter()
            .filter(|def| def.name == name && version.is_none_or(|v| v == def.version))
            .max_by_key(|def| def.version)
            .ok_or_else(|| MISSING.into())
    }

    pub(super) fn run_plan(&self, run: &Entry) -> Result<Definition, String> {
        if let Some(plan) = &run.expanded {
            return Ok((**plan).clone());
        }
        let definition = self.definition(&run.workflow, Some(run.version))?;
        if definition.has_input_loops() {
            return Err(INVALID.into());
        }
        Ok(definition.clone())
    }

    pub(super) fn define(&mut self, definition: Definition) -> Result<(), String> {
        self.children(&definition)?;
        if let Ok(old) = self.definition(&definition.name, Some(definition.version)) {
            if *old != definition {
                return Err(
                    "This version already exists. Increase the version to change its steps.".into(),
                );
            }
            return Ok(());
        }
        if self.definitions.len() >= 128 {
            return Err(FULL.into());
        }
        if self
            .runs
            .iter()
            .any(|r| r.workflow == definition.name && r.version == definition.version)
        {
            return Err(
                "Run history already uses that version. Increase the version number.".into(),
            );
        }
        if !self.pools_ordered(Some(&definition)) {
            return Err("These pools could wait for each other forever. Enter pools in the same order in every saved workflow and version, and invoke a child outside a pool that it needs.".into());
        }
        self.definitions.push(definition);
        self.definitions
            .sort_by(|a, b| a.name.cmp(&b.name).then_with(|| b.version.cmp(&a.version)));
        Ok(())
    }

    pub(super) fn snapshot(&self) -> Box<Snapshot> {
        Box::new(Snapshot {
            enabled: self.enabled,
            store_revision: self.shared.revision,
            store_size: self.shared.count(),
            timers: self.timers().cloned().collect(),
            hooks: self.hooks.iter().map(|entry| entry.hook.clone()).collect(),
            workflows: self
                .definitions
                .iter()
                .map(|def| def.summary(self.agent_count(def)))
                .collect(),
            runs: self.runs.iter().map(|run| run.summary(false)).collect(),
            questions: self.runs.iter().rev().filter_map(Entry::question).collect(),
            ..Snapshot::default()
        })
    }

    pub(super) fn read(&self, action: &Action) -> Result<Box<Snapshot>, String> {
        match action {
            Action::List => Ok(self.snapshot()),
            Action::Store { prefix } => Ok(self.stored(prefix)),
            Action::Show { run_id } => {
                let mut snapshot = self.snapshot();
                snapshot.detail = Some(
                    self.runs
                        .iter()
                        .find(|run| &run.run_id == run_id)
                        .ok_or("No such workflow run.")?
                        .detail(),
                );
                Ok(snapshot)
            }
            Action::Get { name, version } => {
                let mut snapshot = self.snapshot();
                let def = self.definition(name, *version)?;
                snapshot.children = self.children(def)?.into_iter().cloned().collect();
                snapshot.definition = Some(def.clone());
                Ok(snapshot)
            }
            _ => Err(OFFLINE.into()),
        }
    }
}

impl Entry {
    pub(super) fn valid_outputs(&self, def: &Definition) -> bool {
        if let Some(program) = &def.program
            && (program
                .check_input(&self.input, self.project.as_deref())
                .is_err()
                || self.visible_steps != Some(def.step_count()))
        {
            return false;
        }
        // Only a branch can leave steps out. Take it again, so an edited file
        // cannot mark a question or a stop as passed.
        let mut passing = 0;
        let valid = self.steps.iter().zip(&def.steps).all(|(record, step)| {
            if passing > 0 {
                passing -= 1;
                return record.skipped
                    && !record.no_answer
                    && record.result.is_none()
                    && record.status == StepStatus::Completed;
            }
            if record.skipped {
                return false;
            }
            if let Step::Control { action, .. } = step
                && record.status == StepStatus::Completed
            {
                match action.passes(self) {
                    Ok(count) => passing = count,
                    Err(_) => return false,
                }
            }
            if record.no_answer {
                let can_be_empty = match step {
                    Step::Ask { .. } | Step::Wait { .. } => true,
                    Step::Control { action, .. } => action.can_be_undefined(),
                    _ => false,
                };
                return def.program.is_some()
                    && can_be_empty
                    && record.status == StepStatus::Completed
                    && record.result.is_none();
            }
            if record.status != StepStatus::Completed {
                return true;
            }
            let value = record.result.as_ref().unwrap_or(&Value::Null);
            if let Step::Agent {
                returns: Some(shape),
                catch: false,
                ..
            } = step
            {
                return shape.accepts(value);
            }
            def.program
                .as_ref()
                .is_none_or(|program| program.check_output(step.name(), value).is_ok())
        });
        valid && passing == 0
    }

    // Only a saved Ready step can issue a prompt. Do not guess a cursor from
    // an inconsistent transcript, even when the rest of the file parses.
    fn valid_checkpoint(&self, book: &Book, definition: Option<&Definition>) -> bool {
        if Uuid::try_parse(&self.run_id).is_err()
            || self.is_project_start()
                && (self.actor.is_some()
                    || self.parent_run_id.is_some()
                    || self.project.is_none()
                    || definition.is_some_and(|def| !def.allows_project_start()))
            || self.actor.as_ref().is_some_and(|actor| {
                !actor.valid() || self.project.as_ref().is_some_and(|id| id != &actor.project)
            })
            || self
                .parent_run_id
                .as_ref()
                .is_some_and(|id| Uuid::try_parse(id).is_err())
            || !identifier(&self.workflow)
            || self
                .project
                .as_deref()
                .is_some_and(|id| Uuid::try_parse(id).is_err())
            || !label(&self.title, 512)
            || self.version == 0
            || self.revision == 0
            || self.total > MAX_STEPS
            || self.steps.len() > self.total
            || definition.is_some_and(|def| !self.valid_outputs(def))
            || !self.valid_end(definition)
            || self.started_at.parse::<Timestamp>().is_err()
            || self.updated_at.parse::<Timestamp>().is_err()
            || self.steps.iter().any(StepRecord::malformed)
        {
            return false;
        }
        if !self.lanes.is_empty() {
            return self.valid_group(book, definition);
        }
        self.valid_cursor(definition)
            && (self.phase.status().ended()
                || definition.is_some_and(|def| self.valid_scope(book, def)))
    }

    // Even a trigger with no agent steps belongs to its serving project.
    pub(super) fn valid_scope(&self, book: &Book, definition: &Definition) -> bool {
        let scoped = book.agent_count(definition) > 0 || self.has_project_trigger();
        scoped == self.project.is_some()
    }

    // The last record is the current step, and the phase is one it allows.
    pub(super) fn valid_cursor(&self, definition: Option<&Definition>) -> bool {
        let Some((current, preceding)) = self.steps.split_last() else {
            return false;
        };
        if preceding
            .iter()
            .any(|step| step.status != StepStatus::Completed)
        {
            return false;
        }
        // While its cleanup runs, a run's body is checked as it ended.
        match self.body_phase() {
            Phase::Completed => {
                return self.steps.len() == self.total && current.status == StepStatus::Completed;
            }
            Phase::Stopped(_) | Phase::Skipped(_) | Phase::Returned(_) => {
                return current.status == StepStatus::Completed;
            }
            // A run cancelled during its cleanup had finished its body.
            Phase::Cancelled(_) => {
                return current.status == StepStatus::Failed
                    || (self.on_end.is_some() && current.status == StepStatus::Completed);
            }
            _ => {}
        }
        let Some(definition) = definition else {
            return false;
        };
        if definition.steps.len() != self.total
            || self
                .steps
                .iter()
                .zip(&definition.steps)
                .any(|(record, step)| record.name != step.name() || record.kind != step.kind())
        {
            return false;
        }
        let step = &definition.steps[preceding.len()];
        if let Phase::Paused { uncertain } = self.phase {
            return current.status == StepStatus::Failed
                && (!uncertain || matches!(step, Step::Agent { .. }));
        }
        if current.status != StepStatus::Running || current.result.is_some() {
            return false;
        }
        let deadline = current
            .started_at
            .parse::<Timestamp>()
            .ok()
            .and_then(|start| step.wait_deadline(start));
        match (&self.phase, step) {
            (Phase::Child { .. }, Step::Invoke { .. }) => current.child_run_id.is_some(),
            (Phase::Queue { .. }, _) => self.valid_queue(definition),
            (Phase::Retry { until }, Step::Value { .. } | Step::Store { .. }) => {
                current.valid_retry(definition, *until)
            }
            (
                Phase::Wait { channel, until },
                Step::Wait {
                    channel: source, ..
                },
            ) => {
                *until == deadline
                    && source
                        .as_ref()
                        .map(|s| self.text(s))
                        .transpose()
                        .is_ok_and(|value| &value == channel)
            }
            (Phase::Ready | Phase::Agent { .. }, Step::Agent { brief, title, .. }) => {
                (!matches!(self.phase, Phase::Ready) || current.thread_id.is_none())
                    && self.text(brief).is_ok_and(|text| !text.trim().is_empty())
                    && title
                        .as_ref()
                        .is_none_or(|title| self.text(title).is_ok_and(|text| label(&text, 512)))
            }
            (
                Phase::Ask {
                    request,
                    kind,
                    until,
                },
                Step::Ask { question_kind, .. },
            ) => {
                *until == deadline
                    && kind == question_kind
                    && self.prompt(step).is_ok_and(|expected| &expected == request)
            }
            (Phase::Sleep { until }, Step::Sleep { seconds, .. }) => current
                .started_at
                .parse::<Timestamp>()
                .is_ok_and(|start| start.as_millisecond() + i64::from(*seconds) * 1000 == *until),
            _ => false,
        }
    }
}

impl StepRecord {
    pub(super) fn malformed(&self) -> bool {
        !self.valid_name()
            || self
                .child_run_id
                .as_ref()
                .is_some_and(|id| self.kind != "invoke" || Uuid::try_parse(id).is_err())
            || self.attempts == 0
            || self.failures.len() > 8
            || self.started_at.parse::<Timestamp>().is_err()
            || self.ended_at.is_some() == (self.status == StepStatus::Running)
            || self
                .thread_id
                .as_deref()
                .is_some_and(|id| self.kind != "agent" || Uuid::try_parse(id).is_err())
    }
}
