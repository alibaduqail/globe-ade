//! A workflow's `onEnd` cleanup. It is one record beside the journal and never
//! a body step, because the body can end at any statement. Every checkpoint
//! gives an ended run the cleanup it still owes, and a try commits together
//! with its store write and the run's final phase, or not at all.
use super::{
    Book, Definition, Entry, Failure, Phase, Registry, Step, StepRecord, StepStatus,
    machine::STALE, source::Text, store::FULL,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const NAME: &str = "onEnd";
/// The waits before the retries of a cleanup after a normal end, as T3 retries
/// it three times from two seconds. The run then pauses at its cleanup.
const NORMAL: [u32; 3] = [2, 4, 8];
/// The waits between the five tries of a cancelled run's cleanup. The first
/// try comes at once, and nothing tries again after the fifth.
const CANCELLED: [u32; 4] = [300, 1_200, 4_800, 18_000];
const RUNNING: &str = "Running onEnd.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct End {
    pub(super) step: StepRecord,
    /// How the body ended, restored once the cleanup works. A cancelled run
    /// has ended already and keeps none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) then: Option<Phase>,
    /// The failed tries since the cleanup began, resumed or was cancelled.
    pub(super) tries: u32,
    /// When the next try is due. None once it worked, paused or gave up, and
    /// while a resumed run waits for its places.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) until: Option<i64>,
}

impl End {
    fn delays(&self) -> &'static [u32] {
        if self.then.is_some() {
            &NORMAL
        } else {
            &CANCELLED
        }
    }

    // A cancel or a resume begins a new series of tries.
    fn restart(&mut self, now: Timestamp) -> Result<(), String> {
        let step = &mut self.step;
        if step.status == StepStatus::Failed {
            step.attempts = step.attempts.checked_add(1).ok_or(STALE)?;
            let failure = Failure {
                retrying: false,
                thread_id: None,
                detail: step.detail.take().unwrap_or_default(),
                ended_at: step.ended_at.take().unwrap_or_default(),
            };
            keep(step, failure);
            step.status = StepStatus::Running;
        }
        step.started_at = now.to_string();
        step.detail = None;
        self.tries = 0;
        Ok(())
    }
}

fn keep(step: &mut StepRecord, failure: Failure) {
    step.failures.push(failure);
    if step.failures.len() > 8 {
        step.failures.remove(0);
    }
}

fn after(start: Timestamp, seconds: u32) -> Option<Timestamp> {
    Timestamp::from_millisecond(start.as_millisecond() + i64::from(seconds) * 1_000).ok()
}

fn ended_body(phase: &Phase) -> bool {
    matches!(
        phase,
        Phase::Completed | Phase::Returned(_) | Phase::Stopped(_) | Phase::Skipped(_)
    )
}

impl Definition {
    pub(super) fn on_end(&self) -> Option<&Step> {
        self.program.as_ref()?.on_end.as_ref()
    }
}

impl Entry {
    /// What `onEnd` reads as its second argument.
    pub(super) fn end_value(&self) -> Option<Value> {
        let end = self.on_end.as_ref()?;
        let (outcome, reason) = match end.then.as_ref().unwrap_or(&self.phase) {
            Phase::Completed | Phase::Returned(_) => ("completed", None),
            Phase::Stopped(reason) => ("stopped", Some(reason)),
            Phase::Skipped(reason) => ("skipped", Some(reason)),
            Phase::Cancelled(reason) => ("cancelled", Some(reason)),
            _ => return None,
        };
        let mut value = json!({"id": self.run_id, "outcome": outcome});
        if let Some(reason) = reason {
            value["reason"] = json!(reason);
        }
        Some(value)
    }

    /// Body records in plan order, any unfinished lanes, then the cleanup.
    pub(super) fn journal(&self) -> impl DoubleEndedIterator<Item = &StepRecord> {
        self.records()
            .chain(self.on_end.as_ref().map(|end| &end.step))
    }

    /// The phase the body ended in while its cleanup runs or waits.
    pub(super) fn body_phase(&self) -> &Phase {
        self.on_end
            .as_ref()
            .and_then(|end| end.then.as_ref())
            .unwrap_or(&self.phase)
    }

    /// A run that still owes a try keeps its version and its history.
    pub(super) fn cleanup_owed(&self) -> bool {
        self.on_end
            .as_ref()
            .is_some_and(|end| end.step.status == StepStatus::Running)
    }

    /// What the run shows while its cleanup is all that is left.
    pub(super) fn end_detail(&self) -> Option<String> {
        let end = self.on_end.as_ref()?;
        Some(end.step.detail.clone().unwrap_or_else(|| RUNNING.into()))
    }

    fn end_due(&self, now: Timestamp) -> bool {
        self.on_end
            .as_ref()
            .and_then(|end| end.until)
            .is_some_and(|due| due <= now.as_millisecond())
    }

    // The run ended at its last change, so the cleanup begins then.
    fn begin_end(&mut self, step: &Step) {
        let at = self
            .updated_at
            .parse::<Timestamp>()
            .unwrap_or(Timestamp::UNIX_EPOCH);
        let then = if matches!(self.phase, Phase::Cancelled(_)) {
            None
        } else {
            Some(std::mem::replace(&mut self.phase, Phase::Ending))
        };
        self.on_end = Some(End {
            step: StepRecord::open(step, at),
            then,
            tries: 0,
            until: Some(at.as_millisecond()),
        });
    }

    pub(super) fn cancel_ending(&mut self, reason: String, now: Timestamp) -> Result<(), String> {
        let end = self.on_end.as_mut().ok_or(STALE)?;
        end.then.take().ok_or(STALE)?;
        end.restart(now)?;
        end.until = Some(now.as_millisecond());
        self.phase = Phase::Cancelled(reason);
        Ok(())
    }

    pub(super) fn resume_ending(
        &mut self,
        plan: &Definition,
        now: Timestamp,
    ) -> Result<(), String> {
        if !matches!(self.phase, Phase::Paused { uncertain: false }) {
            return Err("Only a paused run can resume.".into());
        }
        // A paused run gave back its places, and its cleanup runs inside them.
        let queue = self.return_detail(plan);
        let end = self.on_end.as_mut().ok_or(STALE)?;
        end.restart(now)?;
        self.phase = match queue {
            Some(detail) => {
                end.step.detail = Some(detail);
                end.until = None;
                Phase::Queue { returning: true }
            }
            None => {
                end.until = Some(now.as_millisecond());
                Phase::Ending
            }
        };
        Ok(())
    }

    pub(super) fn end_admitted(&mut self, now: Timestamp) -> Result<(), String> {
        let end = self.on_end.as_mut().ok_or(STALE)?;
        end.step.detail = None;
        end.until = Some(now.as_millisecond());
        self.phase = Phase::Ending;
        Ok(())
    }

    fn finish_try(&mut self, result: Result<(), String>, now: Timestamp) -> Result<(), String> {
        let end = self.on_end.as_mut().ok_or(STALE)?;
        let error = match result {
            Ok(()) => {
                end.step.status = StepStatus::Completed;
                end.step.ended_at = Some(now.to_string());
                end.step.detail = None;
                end.until = None;
                if let Some(phase) = end.then.take() {
                    self.phase = phase;
                }
                return Ok(());
            }
            Err(error) => error.chars().take(512).collect::<String>(),
        };
        let delays = end.delays();
        end.tries = end.tries.checked_add(1).ok_or(STALE)?;
        let wake = (end.tries as usize)
            .checked_sub(1)
            .and_then(|tried| delays.get(tried))
            .and_then(|&delay| after(now, delay));
        if let Some(wake) = wake {
            let step = &mut end.step;
            step.attempts = step.attempts.checked_add(1).ok_or(STALE)?;
            keep(
                step,
                Failure {
                    retrying: true,
                    thread_id: None,
                    detail: error,
                    ended_at: now.to_string(),
                },
            );
            step.detail = Some(format!(
                "Retry {} of {} at {wake}.",
                end.tries,
                delays.len()
            ));
            end.until = Some(wake.as_millisecond());
            return Ok(());
        }
        self.halt_ending(&error, now);
        Ok(())
    }

    /// Stop trying. After a normal end the run pauses at its cleanup, as it
    /// does when a full history stops it. A cancelled run has ended, so its
    /// failure stays on the record and nothing tries again.
    pub(super) fn halt_ending(&mut self, detail: &str, now: Timestamp) {
        let Some(end) = self.on_end.as_mut() else {
            return;
        };
        end.step.status = StepStatus::Failed;
        end.step.detail = Some(detail.chars().take(512).collect());
        end.step.ended_at = Some(now.to_string());
        end.until = None;
        if end.then.is_some() {
            self.pauses = self.pauses.saturating_add(1);
            self.phase = Phase::Paused { uncertain: false };
        }
    }

    // The cleanup sees the run with its own record last, as a body step sees
    // the time of its attempt.
    fn end_view(&self) -> Self {
        let mut view = self.clone();
        view.steps
            .extend(self.on_end.as_ref().map(|end| end.step.clone()));
        view
    }

    /// Whether the saved cleanup fits its run. A try is owed only while the
    /// version can still run it, and its next time follows the failures.
    pub(super) fn valid_end(&self, plan: Option<&Definition>) -> bool {
        let Some(end) = &self.on_end else {
            return !matches!(self.phase, Phase::Ending)
                && !(self.phase.status().ended() && plan.and_then(Definition::on_end).is_some());
        };
        let step = &end.step;
        let owed = step.status == StepStatus::Running;
        let expected = plan.and_then(Definition::on_end);
        let record = step.name == NAME
            && matches!(step.kind.as_str(), "step" | "store")
            && expected.is_none_or(|on_end| on_end.kind() == step.kind)
            && (expected.is_some() || !owed)
            && step.attempts > 0
            && step.failures.len() <= 8
            && step.thread_id.is_none()
            && step.child_run_id.is_none()
            && step.place.is_none()
            && !step.skipped
            && !step.no_answer
            && step.result.is_none()
            && step.started_at.parse::<Timestamp>().is_ok()
            && step.ended_at.is_some() != owed
            && step
                .ended_at
                .as_ref()
                .is_none_or(|at| at.parse::<Timestamp>().is_ok());
        let series = match step.status {
            StepStatus::Running => self.valid_wake(end),
            // A full history can stop a series before its last try.
            StepStatus::Failed => {
                end.tries as usize <= end.delays().len() + 1 && end.until.is_none()
            }
            StepStatus::Completed => {
                end.tries as usize <= end.delays().len()
                    && end.until.is_none()
                    && end.then.is_none()
            }
        };
        let phase = match (&self.phase, &end.then) {
            (Phase::Ending, Some(then)) => owed && ended_body(then),
            (Phase::Queue { returning: true }, Some(then)) => {
                owed && end.until.is_none()
                    && ended_body(then)
                    && plan.is_some_and(|plan| self.return_detail(plan).is_some())
            }
            (Phase::Paused { uncertain: false }, Some(then)) => {
                step.status == StepStatus::Failed && ended_body(then)
            }
            (Phase::Cancelled(_), None) => true,
            (phase, None) => ended_body(phase) && step.status == StepStatus::Completed,
            _ => false,
        };
        record && series && phase
    }

    fn valid_wake(&self, end: &End) -> bool {
        let Some(tried) = (end.tries as usize).checked_sub(1) else {
            return end.until.is_some() != matches!(self.phase, Phase::Queue { .. });
        };
        let Some(failure) = end.step.failures.last() else {
            return false;
        };
        failure.retrying
            && failure.thread_id.is_none()
            && failure
                .ended_at
                .parse::<Timestamp>()
                .ok()
                .zip(end.delays().get(tried))
                .and_then(|(failed, &delay)| after(failed, delay))
                .is_some_and(|wake| end.until == Some(wake.as_millisecond()))
    }
}

impl Book {
    fn end_step(&self, run: &Entry) -> Option<&Step> {
        self.definition(&run.workflow, Some(run.version))
            .ok()?
            .on_end()
    }

    /// Give each ended run the cleanup it still owes. This only records it, so
    /// every checkpoint can call it, and it runs before a parent can collect
    /// the run and before its expanded plan is dropped.
    pub(super) fn begin_ends(&mut self) {
        for index in 0..self.runs.len() {
            let run = &self.runs[index];
            if run.on_end.is_some() || !run.phase.status().ended() {
                continue;
            }
            let Some(step) = self.end_step(run).cloned() else {
                continue;
            };
            self.runs[index].begin_end(&step);
        }
    }

    fn ends_due(&self, now: Timestamp, project: Option<&str>) -> Vec<usize> {
        if !self.enabled {
            return Vec::new();
        }
        (0..self.runs.len())
            .filter(|&index| {
                let run = &self.runs[index];
                run.end_due(now) && self.in_scope(run, project)
            })
            .collect()
    }

    /// The first time a cleanup of this host is due.
    pub(super) fn next_end(&self, project: Option<&str>) -> Option<i64> {
        if !self.enabled {
            return None;
        }
        self.runs
            .iter()
            .filter(|run| self.in_scope(run, project))
            .filter_map(|run| run.on_end.as_ref()?.until)
            .min()
    }

    /// Begin owed cleanups and make the tries that are due. A try reads and
    /// writes the store in this book, so it is saved with the checkpoint that
    /// records its outcome.
    pub(super) fn settle_ends(
        &mut self,
        now: Timestamp,
        project: Option<&str>,
    ) -> Result<(), String> {
        self.begin_ends();
        for index in self.ends_due(now, project) {
            let Some(step) = self.end_step(&self.runs[index]).cloned() else {
                continue;
            };
            let view = self.runs[index].end_view();
            let result = match &step {
                Step::Value {
                    value: Text::Source(expr),
                    ..
                } => expr.optional(&view).map(drop),
                Step::Store {
                    key,
                    access: Some(access),
                    ..
                } => self.shared.access(&view, key, access, |_| Ok(())).map(drop),
                _ => Err(STALE.into()),
            };
            let run = &mut self.runs[index];
            run.finish_try(result, now)?;
            run.touch(now)?;
        }
        Ok(())
    }
}

impl Registry {
    /// Make the tries that are due. When the result would overfill the saved
    /// history, each counts as failed, so a full history can't make one spin.
    pub(super) fn end_due(&mut self, now: Timestamp) -> Result<(), String> {
        let project = self.hook_project.clone();
        if self.book.ends_due(now, project.as_deref()).is_empty() {
            return Ok(());
        }
        let next = self.book.clone();
        match self.commit(next, now, false) {
            Err(error) if error == FULL => {
                let mut recovery = self.book.clone();
                for index in recovery.ends_due(now, project.as_deref()) {
                    let run = &mut recovery.runs[index];
                    run.finish_try(Err(FULL.into()), now)?;
                    run.touch(now)?;
                }
                self.commit(recovery, now, true)
            }
            result => result,
        }
    }
}
