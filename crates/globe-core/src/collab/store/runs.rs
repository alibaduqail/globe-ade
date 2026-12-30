use super::*;

const STALE: &str = "This request is no longer available. Refresh the pull request.";

fn open(pull: &Pull) -> bool {
    matches!(pull.status.as_str(), "Open" | "Draft")
}

impl Store {
    pub fn observe(&mut self, pull: Pull) -> Result<(), String> {
        let number = pull.number;
        if number == 0 || pull.head.is_empty() {
            return Err("Invalid pull request.".into());
        }
        let existing = self.data.pulls.iter().position(|p| p.number == number);
        if existing.is_some_and(|i| self.data.pulls[i] == pull) {
            return Ok(());
        }

        let mut state = self.edit()?;
        let head: String = pull.head.chars().take(8).collect();
        let body = format!(
            "{} · #{} {} by {} · {} → {}\n{}",
            pull.status, number, pull.title, pull.author, head, pull.base, pull.checks
        );
        if let Some(i) = existing {
            let old = &state.pulls[i];
            let changed = old.head != pull.head || old.base != pull.base || !open(&pull);
            if changed || old.checks != pull.checks || old.can_rerun != pull.can_rerun {
                state.submitted.retain(|n| *n != number);
            }
            for run in state.runs.iter_mut().filter(|r| r.number == number) {
                if (run.state == Progress::Waiting && (changed || !pull.can_rerun))
                    || (run.state == Progress::Running && changed)
                {
                    run.state = Progress::Superseded;
                }
            }
            state.pulls[i] = pull;
        } else {
            state.pulls.push(pull)
        }
        state.add(Room::Pull(number), 0, body, None, None)?;
        self.commit(state)
    }
}

impl Data {
    // GitHub may still show the original failures just after a successful submission.
    pub(super) fn current_pulls(&self) -> Vec<Pull> {
        let mut pulls = self.pulls.clone();
        for pull in &mut pulls {
            if self.submitted.contains(&pull.number) {
                pull.can_rerun = false
            }
        }
        pulls
    }

    pub(super) fn request(
        &mut self,
        actor: &Member,
        number: u64,
        head: String,
    ) -> Result<(), String> {
        if !self
            .pulls
            .iter()
            .any(|p| p.number == number && p.head == head && p.can_rerun && open(p))
            || self.submitted.contains(&number)
            || self.runs.iter().any(|r| {
                r.number == number && matches!(r.state, Progress::Waiting | Progress::Running)
            })
        {
            return Err(STALE.into());
        }
        self.runs.push(Run {
            id: self.revision,
            number,
            head,
            by: actor.id,
            admin: None,
            state: Progress::Waiting,
        });
        self.add(
            Room::Pull(number),
            0,
            format!("{} requested a rerun of the failed checks.", actor.name),
            None,
            None,
        )
    }

    pub(super) fn decide(&mut self, actor: &Member, id: u64, approve: bool) -> Result<(), String> {
        let run = self
            .runs
            .iter_mut()
            .find(|r| r.id == id && r.state == Progress::Waiting)
            .ok_or(STALE)?;
        run.admin = Some(actor.id);
        run.state = if approve {
            Progress::Running
        } else {
            Progress::Declined
        };
        let number = run.number;
        let action = if approve { "approved" } else { "declined" };
        self.add(
            Room::Pull(number),
            0,
            format!("{} {action} the rerun request.", actor.name),
            None,
            None,
        )
    }

    pub(super) fn report(&mut self, actor: &Member, id: u64, ok: bool) -> Result<(), String> {
        let run = self
            .runs
            .iter_mut()
            .find(|r| r.id == id && r.admin == Some(actor.id) && r.state == Progress::Running)
            .ok_or(STALE)?;
        let number = run.number;
        run.state = if ok {
            Progress::Finished
        } else {
            Progress::Failed
        };
        if ok && self.pulls.iter().any(|p| p.number == number && p.can_rerun) {
            self.submitted.push(number)
        }
        let result = if ok {
            "submitted the rerun"
        } else {
            "couldn’t submit the rerun"
        };
        self.add(
            Room::Pull(number),
            0,
            format!("{} {result}.", actor.name),
            None,
            None,
        )
    }
}
