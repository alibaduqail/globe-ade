//! Step retries wait inside a pool. A pause, including a timed one, gives
//! back its places and has to queue again. Neither can resend an agent turn.
use super::{
    Book, Change, Definition, Entry, Failure, Phase, Registry, Step, StepRecord, machine::STALE,
    store::FULL,
};
use jiff::Timestamp;

fn after(start: Timestamp, seconds: u32) -> Option<Timestamp> {
    Timestamp::from_millisecond(start.as_millisecond() + i64::from(seconds) * 1_000).ok()
}

impl StepRecord {
    // A manual resume or a resumeAfter starts a fresh series of attempts.
    fn tried(&self) -> usize {
        self.failures
            .iter()
            .rev()
            .take_while(|f| f.retrying)
            .count()
    }

    fn delays<'a>(&self, def: &'a Definition) -> Option<&'a [u32]> {
        def.program
            .as_ref()?
            .retries
            .get(&self.name)
            .map(Vec::as_slice)
    }

    pub(super) fn valid_retry(&self, def: &Definition, until: i64) -> bool {
        let Some(tried) = self.tried().checked_sub(1) else {
            return false;
        };
        self.thread_id.is_none()
            && self.child_run_id.is_none()
            && self
                .failures
                .last()
                .and_then(|failure| {
                    let failed = failure.ended_at.parse::<Timestamp>().ok()?;
                    after(failed, *self.delays(def)?.get(tried)?)
                })
                .is_some_and(|time| time.as_millisecond() == until)
    }
}

impl Entry {
    pub(super) fn defer_retry(&mut self, def: &Definition, error: &str, now: Timestamp) -> bool {
        let Some(step) = self.steps.last_mut() else {
            return false;
        };
        let Some(delays) = step.delays(def) else {
            return false;
        };
        let tried = step.tried();
        let Some(wake) = delays.get(tried).and_then(|&delay| after(now, delay)) else {
            return false;
        };
        step.failures.push(Failure {
            retrying: true,
            thread_id: None,
            detail: error.chars().take(512).collect(),
            ended_at: now.to_string(),
        });
        if step.failures.len() > 8 {
            step.failures.remove(0);
        }
        step.detail = Some(format!(
            "Retry {} of {} at {wake}.",
            tried + 1,
            delays.len()
        ));
        self.phase = Phase::Retry {
            until: wake.as_millisecond(),
        };
        true
    }

    pub(super) fn retry_step(&mut self, def: &Definition, now: Timestamp) -> Result<(), String> {
        let step = self.steps.last_mut().ok_or(STALE)?;
        step.attempts = step.attempts.checked_add(1).ok_or(STALE)?;
        step.started_at = now.to_string();
        step.detail = None;
        self.repeat(def, now)
    }

    fn resumes_at(&self, def: &Definition) -> Option<Timestamp> {
        // A person decides when to retry a cleanup that failed, as in T3.
        if !matches!(self.phase, Phase::Paused { uncertain: false }) || self.on_end.is_some() {
            return None;
        }
        let failed = self.failed_steps(def);
        // Only a failed calculation or transactional store step is repeatable.
        // An overfull history needs cleanup and must not spin on a timer.
        if failed.is_empty()
            || failed.iter().any(|(record, step)| {
                record.detail.as_deref() == Some(FULL)
                    || !matches!(step, Step::Value { .. } | Step::Store { .. })
            })
        {
            return None;
        }
        let index = self.pauses.checked_sub(1)? as usize;
        let seconds = *def.program.as_ref()?.resume_after.get(index)?;
        let ended = failed
            .iter()
            .map(|(record, _)| record.ended_at.as_ref()?.parse::<Timestamp>().ok())
            .collect::<Option<Vec<_>>>()?;
        after(ended.into_iter().max()?, seconds)
    }

    pub(super) fn pause_step(&mut self, def: &Definition, error: &str, now: Timestamp) {
        self.fail(error, false, now);
        if let Some(time) = self.resumes_at(def)
            && let Some(step) = self.steps.last_mut()
        {
            let reason: String = error.chars().take(440).collect();
            step.detail = Some(format!("{reason} Resumes at {time}."));
        }
    }
}

impl Book {
    pub(super) fn next_resume(&self, project: Option<&str>) -> Option<(i64, usize)> {
        if !self.enabled {
            return None;
        }
        self.runs
            .iter()
            .enumerate()
            .filter(|(_, run)| {
                matches!(run.phase, Phase::Paused { uncertain: false })
                    && self.in_scope(run, project)
            })
            .filter_map(|(index, run)| {
                Some((run.resumes_at(self.plan(run)?)?.as_millisecond(), index))
            })
            .min()
    }
}

impl Registry {
    pub(super) fn resume_due(&mut self, now: Timestamp) -> Result<(), String> {
        let Some((due, index)) = self.book.next_resume(self.hook_project.as_deref()) else {
            return Ok(());
        };
        if now.as_millisecond() < due {
            return Ok(());
        }
        // The registry lock covers both selection and the new revision. A
        // simultaneous user resume can only win before or after this change.
        let mut next = self.book.clone();
        next.apply_change(index, Change::Resume, now)?;
        match self.commit(next, now, false) {
            Err(error) if error == FULL => {
                let mut recovery = self.book.clone();
                let plan = recovery.run_plan(&recovery.runs[index]).ok();
                let run = &mut recovery.runs[index];
                run.halt(plan.as_ref(), None, FULL, now)?;
                run.touch(now)?;
                self.commit(recovery, now, true)
            }
            result => result,
        }
    }
}
