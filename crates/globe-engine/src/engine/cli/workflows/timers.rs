//! Scheduling and starting a run are one profile transaction. No timer can
//! dispatch a prompt before both its next slot and its run are durable.
use super::*;
use crate::engine::cli::schedules::{GRACE_MS, Schedule};
use jiff::tz::TimeZone;
use std::collections::HashSet;

const LIMIT: usize = 64;
const STALE: &str = "This schedule changed. Refresh schedules and try again.";
const INPUT: &str = "Use a JSON object without scheduledAt. Globe fills that field for each run.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleRequest {
    pub id: String,
    pub workflow: String,
    pub version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_source: Option<String>,
    pub project: Option<String>,
    pub subject: Option<String>,
    pub input: Value,
    pub schedule: Schedule,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum TimerChange {
    Pause,
    Resume,
    Remove,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Timer {
    pub id: String,
    pub revision: u64,
    pub workflow: String,
    pub version: u32,
    pub project: Option<String>,
    pub subject: Option<String>,
    pub schedule: Schedule,
    pub paused: bool,
    pub next_ms: Option<i64>,
    pub last_scheduled_ms: Option<i64>,
    pub last_run_id: Option<String>,
    pub skipped_ms: Option<i64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Trigger {
    timer: Timer,
    input: Value,
    // Saved with the schedule when its groups could run side by side.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    parallel: bool,
}

impl Timer {
    pub fn change(&self, change: TimerChange) -> Action {
        Action::Timer {
            id: self.id.clone(),
            revision: self.revision,
            change,
        }
    }

    pub fn due(&self) -> Option<i64> {
        self.next_ms.filter(|_| !self.paused)
    }

    fn touch(&mut self) -> Result<(), String> {
        self.revision = self.revision.checked_add(1).ok_or(STALE)?;
        Ok(())
    }

    fn skip_elapsed(&mut self, now: i64, zone: &TimeZone) -> Result<(), String> {
        let Some(saved) = self.next_ms else {
            return Ok(());
        };
        let due = self.schedule.moved_slot(saved, now, zone)?.unwrap_or(saved);
        if due <= now {
            self.next_ms = self.schedule.next_in(now, Some(due), zone)?;
            self.skipped_ms = Some(due);
        } else {
            self.next_ms = Some(due);
        }
        Ok(())
    }

    fn take_slot(&mut self, now: i64, zone: &TimeZone) -> Result<Option<i64>, String> {
        let due = self.due().filter(|&ms| ms <= now).ok_or(STALE)?;
        self.next_ms = self.schedule.next_in(now, Some(due), zone)?;
        self.touch()?;
        if matches!(self.schedule, Schedule::Fixed { .. }) && now - due > GRACE_MS {
            self.skipped_ms = Some(due);
            // A long sleep may cover yesterday's expired slot and today's
            // eligible one. Check just the grace window, never replay a backlog.
            return Ok(self
                .schedule
                .next_in(now - GRACE_MS - 1, None, zone)?
                .filter(|&ms| ms <= now && ms > due));
        }
        Ok(Some(due))
    }
}

impl Trigger {
    fn entry(&self, book: &Book, due: i64, now: Timestamp) -> Result<Entry, String> {
        let mut input = self.input.clone();
        let fields = input.as_object_mut().ok_or(INPUT)?;
        let scheduled = Timestamp::from_millisecond(due).map_err(|_| STALE)?;
        let stamp = format!("{scheduled:.3}");
        if fields
            .insert("scheduledAt".into(), Value::String(stamp.clone()))
            .is_some()
        {
            return Err(INPUT.into());
        }
        let project = self.timer.project.clone();
        Entry::new(
            book,
            book.definition(&self.timer.workflow, Some(self.timer.version))?,
            if self.parallel {
                StartScope::Approved(project)
            } else {
                StartScope::Project(project)
            },
            Some(format!("trigger:{}:{stamp}", self.timer.id)),
            self.timer.subject.clone(),
            input,
            now,
        )
    }
}

impl Book {
    // On older profiles the run key is the only record of a deleted timer.
    // Recover it before the user can forget that run.
    pub(super) fn recover_removed_timers(&mut self) {
        for run in &self.runs {
            if let Some((id, _)) = run
                .key
                .as_deref()
                .and_then(|key| key.strip_prefix("trigger:"))
                .and_then(|key| key.split_once(':'))
                && let Ok(uuid) = Uuid::try_parse(id)
                && !self.triggers.iter().any(|trigger| trigger.timer.id == id)
            {
                self.removed_timers.insert(uuid);
            }
        }
    }

    pub(super) fn timers(&self) -> impl Iterator<Item = &Timer> {
        self.triggers.iter().map(|trigger| &trigger.timer)
    }

    pub(super) fn timer_due(&self) -> Option<i64> {
        self.enabled
            .then(|| self.timers().filter_map(Timer::due).min())
            .flatten()
    }

    pub(super) fn schedule(
        &mut self,
        engine: &Engine,
        spec: ScheduleRequest,
        now: Timestamp,
    ) -> Result<(), String> {
        let id = Uuid::try_parse(&spec.id).map_err(|_| "Use a UUID for the schedule ID.")?;
        if self.removed_timers.contains(&id) {
            return Err("That schedule was removed. Use a new schedule ID.".into());
        }
        let id = id.to_string();
        let existing = self.triggers.iter().find(|t| t.timer.id == id);
        let version = spec.version.or_else(|| existing.map(|t| t.timer.version));
        let definition = self.definition(&spec.workflow, version)?;
        if let Some(reviewed) = spec.reviewed_source
            && reviewed != definition.source()?
        {
            return Err(
                "This workflow changed. Review the definition again before scheduling it.".into(),
            );
        }
        let project = engine.workflow_project(self.agent_count(definition), spec.project)?;
        if let Some(existing) = existing {
            let timer = &existing.timer;
            return if timer.workflow == spec.workflow
                && timer.version == definition.version
                && timer.project == project
                && timer.subject == spec.subject
                && timer.schedule == spec.schedule
                && existing.input == spec.input
            {
                Ok(())
            } else {
                Err("This ID already belongs to another schedule.".into())
            };
        }
        if !self.enabled {
            return Err(DISABLED.into());
        }
        if self.triggers.len() >= LIMIT {
            return Err("Remove a workflow schedule before adding another.".into());
        }
        let due = spec
            .schedule
            .next(now.as_millisecond(), None)?
            .ok_or("Choose a time in the future.")?;
        let trigger = Trigger {
            timer: Timer {
                id,
                revision: 1,
                workflow: spec.workflow,
                version: definition.version,
                project,
                subject: spec.subject,
                schedule: spec.schedule,
                paused: false,
                next_ms: Some(due),
                last_scheduled_ms: None,
                last_run_id: None,
                skipped_ms: None,
                error: None,
            },
            input: spec.input,
            parallel: self.has_lanes(definition),
        };
        trigger.entry(self, due, now)?;
        self.triggers.insert(0, trigger);
        Ok(())
    }

    pub(super) fn change_timer(
        &mut self,
        id: &str,
        revision: u64,
        change: TimerChange,
        now: Timestamp,
    ) -> Result<(), String> {
        let index = self
            .triggers
            .iter()
            .position(|t| t.timer.id == id && t.timer.revision == revision)
            .ok_or(STALE)?;
        let timer = &mut self.triggers[index].timer;
        match change {
            TimerChange::Remove => {
                self.removed_timers
                    .insert(Uuid::try_parse(id).map_err(|_| STALE)?);
                self.triggers.remove(index);
                return Ok(());
            }
            TimerChange::Pause if timer.due().is_some() => timer.paused = true,
            TimerChange::Resume if timer.paused => {
                if !self.enabled {
                    return Err(DISABLED.into());
                }
                timer.skip_elapsed(now.as_millisecond(), &TimeZone::system())?;
                timer.paused = false;
                timer.error = None;
            }
            _ => return Err(STALE.into()),
        }
        timer.touch()
    }

    pub(super) fn skip_disabled_slots(&mut self, now: Timestamp) -> Result<(), String> {
        let now = now.as_millisecond();
        let zone = TimeZone::system();
        for trigger in &mut self.triggers {
            let timer = &mut trigger.timer;
            if let Some(due) = timer.due() {
                timer.skip_elapsed(now, &zone)?;
                if timer.next_ms != Some(due) {
                    timer.touch()?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn timers_valid(&self) -> bool {
        let mut ids = HashSet::new();
        let valid_time = |ms| Timestamp::from_millisecond(ms).is_ok();
        self.triggers.len() <= LIMIT
            && self.triggers.iter().all(|trigger| {
                let timer = &trigger.timer;
                let Ok(definition) = self.definition(&timer.workflow, Some(timer.version)) else {
                    return false;
                };
                let Ok(id) = Uuid::try_parse(&timer.id) else {
                    return false;
                };
                if definition.requires_loop_review()
                    || self.removed_timers.contains(&id)
                    || !ids.insert(id)
                    || timer.revision == 0
                    || timer.revision == u64::MAX
                    || timer.schedule.next(0, None).is_err()
                    || timer.project.is_some() != (self.agent_count(definition) > 0)
                    || timer
                        .project
                        .as_deref()
                        .is_some_and(|id| Uuid::try_parse(id).is_err())
                    || timer.last_run_id.is_some() != timer.last_scheduled_ms.is_some()
                    || timer
                        .last_run_id
                        .as_deref()
                        .is_some_and(|id| Uuid::try_parse(id).is_err())
                    || timer.next_ms.is_some_and(|ms| !valid_time(ms))
                    || timer
                        .last_scheduled_ms
                        .into_iter()
                        .chain(timer.skipped_ms)
                        .any(|ms| !valid_time(ms) || timer.next_ms.is_some_and(|next| ms >= next))
                    || (timer.error.is_some() && !timer.paused)
                    || !machine::valid_input(&trigger.input)
                    || !trigger.input.is_object()
                    || trigger.input.get("scheduledAt").is_some()
                {
                    return false;
                }
                match timer.schedule {
                    Schedule::Once { at_ms } if timer.next_ms.is_none() => {
                        !timer.paused
                            && (timer.last_scheduled_ms == Some(at_ms)
                                || timer.skipped_ms == Some(at_ms))
                    }
                    Schedule::Once { at_ms } => {
                        timer.next_ms == Some(at_ms)
                            && timer.last_scheduled_ms.is_none()
                            && timer.skipped_ms.is_none()
                    }
                    _ => timer.next_ms.is_some(),
                }
            })
    }
}

impl Registry {
    fn rezone(&mut self, now: Timestamp, zone: &TimeZone) -> Result<(), String> {
        if self.timer_zone.as_ref() == Some(zone) {
            return Ok(());
        }
        let mut changed = None;
        for (index, timer) in self.book.timers().enumerate() {
            if let Some(due) = timer.due()
                && let Some(next_ms) = timer.schedule.moved_slot(due, now.as_millisecond(), zone)?
            {
                let book = changed.get_or_insert_with(|| self.book.clone());
                let timer = &mut book.triggers[index].timer;
                timer.next_ms = Some(next_ms);
                timer.touch()?;
            }
        }
        if let Some(book) = changed {
            self.commit(book, now, false)?;
        }
        self.timer_zone = Some(zone.clone());
        Ok(())
    }

    pub(super) fn fire_timer(&mut self, now: Timestamp, zone: &TimeZone) -> Result<(), String> {
        let ms = now.as_millisecond();
        if !self.book.enabled {
            return Ok(());
        }
        self.rezone(now, zone)?;
        let Some((index, _)) = self
            .book
            .timers()
            .enumerate()
            .filter_map(|(index, t)| t.due().filter(|&due| due <= ms).map(|due| (index, due)))
            .min_by_key(|(_, due)| *due)
        else {
            return Ok(());
        };
        if self.book.runs.len() < MAX_RUNS && self.book.can_start().is_err() {
            return Ok(());
        }
        let mut next = self.book.clone();
        let result = (|| {
            let Some(due) = next.triggers[index].timer.take_slot(ms, zone)? else {
                return self.commit(next, now, false);
            };
            next.can_start()?;
            let trigger = &next.triggers[index];
            let run = trigger.entry(&next, due, now)?;
            if next
                .runs
                .iter()
                .any(|saved| saved.key == run.key && saved.workflow == run.workflow)
            {
                return Err("This scheduled run is already in history.".into());
            }
            let timer = &mut next.triggers[index].timer;
            timer.last_run_id = Some(run.run_id.clone());
            timer.last_scheduled_ms = Some(due);
            next.runs.insert(0, run);
            self.commit(next, now, false)
        })();
        if let Err(error) = result {
            let mut recovery = self.book.clone();
            let timer = &mut recovery.triggers[index].timer;
            timer.paused = true;
            timer.error = Some(error);
            timer.touch()?;
            self.commit(recovery, now, true)?;
        }
        Ok(())
    }
}
