//! The members of a concurrent `Effect.all` run side by side. Each member is a
//! lane with its own journal and phase, and the linear machine drives it
//! through a view: the run's journal followed by the lane's, against the plan
//! before the group followed by the lane's step. When every lane is done their
//! records join the journal in plan order, as the sequential engine writes it.
use super::{
    Book, Change, Definition, Entry, Interrupt, Phase, Step, StepRecord, StepStatus,
    machine::{self, STALE},
    run::Lane,
    source::Group,
};
use jiff::Timestamp;

pub(super) const UNCONFIRMED: &str =
    "Globe could not confirm that the agent stopped. Check its thread.";

impl Lane {
    fn started(&self) -> bool {
        !self.steps.is_empty()
    }

    // Started and not finished. These count against the group's limit.
    fn open(&self) -> bool {
        self.started() && !matches!(self.phase, Phase::Completed)
    }

    fn flying(&self) -> bool {
        matches!(self.phase, Phase::Agent { .. })
    }

    fn failed(&self) -> bool {
        matches!(self.phase, Phase::Paused { .. })
    }

    fn cancelled(&self) -> bool {
        matches!(self.phase, Phase::Cancelled(_))
    }

    /// When the dispatcher has work for this lane. A failed lane stops new
    /// work, but agents already sent finish and are journaled.
    fn due(&self, enabled: bool, halted: bool) -> Option<i64> {
        match self.phase {
            Phase::Agent { stop: Some(_), .. } => Some(0),
            Phase::Agent { .. } if enabled => Some(0),
            Phase::Ready if enabled && !halted && self.started() => Some(0),
            Phase::Retry { until } if enabled && !halted => Some(until),
            _ => None,
        }
    }

    pub(super) fn sends(&self) -> bool {
        self.started() && matches!(self.phase, Phase::Ready)
    }
}

impl Entry {
    /// The journal, then each lane's records in plan order.
    pub(super) fn records(&self) -> impl DoubleEndedIterator<Item = &StepRecord> {
        self.steps
            .iter()
            .chain(self.lanes.iter().flat_map(|lane| &lane.steps))
    }

    pub(super) fn agents_in_flight(&self) -> usize {
        match self.phase {
            Phase::Agent { .. } => 1,
            _ => self.lanes.iter().filter(|lane| lane.flying()).count(),
        }
    }

    pub(super) fn halted(&self) -> bool {
        self.lanes.iter().any(Lane::failed)
    }

    pub(super) fn stopping(&self) -> bool {
        let stop = |phase: &Phase| matches!(phase, Phase::Agent { stop: Some(_), .. });
        stop(&self.phase) || self.lanes.iter().any(|lane| stop(&lane.phase))
    }

    /// Only the host can stop an agent that was sent.
    pub(super) fn stops_on_host(&self) -> bool {
        let sent = |phase: &Phase| {
            matches!(
                phase,
                Phase::Agent { .. } | Phase::Child { .. } | Phase::Paused { uncertain: true }
            )
        };
        sent(&self.phase) || self.lanes.iter().any(|lane| sent(&lane.phase))
    }

    pub(super) fn lane_due(&self, lane: usize, enabled: bool) -> Option<i64> {
        if !matches!(self.phase, Phase::Group) {
            return None;
        }
        self.lanes.get(lane)?.due(enabled, self.halted())
    }

    fn group<'a>(&self, plan: &'a Definition) -> Result<&'a Group, String> {
        plan.group_at(self.steps.len())
            .filter(|group| group.lanes == self.lanes.len())
            .ok_or_else(|| STALE.into())
    }

    pub(super) fn open_group(&mut self, plan: &Definition, lanes: usize, now: Timestamp) {
        self.lanes = vec![
            Lane {
                steps: Vec::new(),
                phase: Phase::Ready,
            };
            lanes
        ];
        self.phase = Phase::Group;
        self.settle_group(plan, now);
    }

    /// A linear run made of the journal and one lane, with the plan it follows.
    pub(super) fn lane_view(
        &self,
        plan: &Definition,
        lane: usize,
    ) -> Result<(Entry, Definition), String> {
        let group = self.group(plan)?;
        if lane >= group.lanes {
            return Err(STALE.into());
        }
        let mut steps = plan.steps[..group.first].to_vec();
        steps.extend_from_slice(&plan.steps[group.range(lane)]);
        let view_plan = Definition {
            steps,
            ..plan.clone()
        };
        let mut view = self.clone();
        let lane = std::mem::take(&mut view.lanes).swap_remove(lane);
        view.steps.extend(lane.steps);
        view.phase = lane.phase;
        view.parallel = false;
        view.on_end = None;
        view.expanded = None;
        view.total = view_plan.steps.len();
        view.visible_steps = view_plan.program.as_ref().map(|_| view_plan.step_count());
        Ok((view, view_plan))
    }

    // The view only adds to its lane. The journal before it never changes.
    pub(super) fn fold(&mut self, lane: usize, view: Entry) {
        let first = self.steps.len();
        debug_assert!(view.steps.len() >= first);
        let mut steps = view.steps;
        self.lanes[lane] = Lane {
            steps: steps.split_off(first),
            phase: view.phase,
        };
        self.pauses = view.pauses;
    }

    fn cancel_reason(&self) -> Option<String> {
        let reasons: Vec<&String> = self
            .lanes
            .iter()
            .filter_map(|lane| match &lane.phase {
                Phase::Cancelled(reason)
                | Phase::Agent {
                    stop: Some(Interrupt::Cancel(reason)),
                    ..
                } => Some(reason),
                _ => None,
            })
            .collect();
        reasons
            .iter()
            .find(|reason| reason.ends_with(UNCONFIRMED))
            .or(reasons.first())
            .map(|reason| (*reason).clone())
    }

    /// The only place that moves a group on. Call it after every lane change.
    pub(super) fn settle_group(&mut self, plan: &Definition, now: Timestamp) {
        let Ok(group) = self.group(plan) else {
            return;
        };
        let limit = group.limit;
        let flying = |run: &Self| run.lanes.iter().any(Lane::flying);
        if let Some(reason) = self.cancel_reason() {
            self.phase = Phase::Group;
            if flying(self) {
                return;
            }
            for index in 0..self.lanes.len() {
                let lane = &self.lanes[index];
                if lane.open()
                    && !lane.cancelled()
                    && let Ok((mut view, _)) = self.lane_view(plan, index)
                {
                    view.cancelled(reason.clone(), now);
                    self.fold(index, view);
                }
            }
            self.phase = Phase::Cancelled(reason);
            return;
        }
        for index in 0..self.lanes.len() {
            if self.halted() || self.lanes.iter().filter(|lane| lane.open()).count() >= limit {
                break;
            }
            if self.lanes[index].started() {
                continue;
            }
            let Ok((mut view, view_plan)) = self.lane_view(plan, index) else {
                return;
            };
            view.advance(&view_plan, now);
            self.fold(index, view);
        }
        if self
            .lanes
            .iter()
            .all(|lane| matches!(lane.phase, Phase::Completed))
        {
            for lane in std::mem::take(&mut self.lanes) {
                self.steps.extend(lane.steps);
            }
            self.phase = Phase::Ready;
            self.advance(plan, now);
            return;
        }
        self.phase = if self.halted() && !flying(self) {
            Phase::Paused {
                uncertain: self
                    .lanes
                    .iter()
                    .any(|lane| matches!(lane.phase, Phase::Paused { uncertain: true })),
            }
        } else {
            Phase::Group
        };
    }

    pub(super) fn apply_group(
        &mut self,
        plan: &Definition,
        change: Change,
        now: Timestamp,
    ) -> Result<(), String> {
        match change {
            Change::Cancel { reason: why } => {
                let detail =
                    machine::reason(why)?.unwrap_or_else(|| "Cancelled by the user.".into());
                for index in 0..self.lanes.len() {
                    let lane = &mut self.lanes[index];
                    if let Phase::Agent { stop, .. } = &mut lane.phase {
                        *stop = Some(Interrupt::Cancel(detail.clone()));
                        continue;
                    }
                    if !lane.open() || lane.cancelled() {
                        continue;
                    }
                    let uncertain = matches!(lane.phase, Phase::Paused { uncertain: true });
                    let (mut view, _) = self.lane_view(plan, index)?;
                    if uncertain {
                        view.recheck_delivery(Some(Interrupt::Cancel(detail.clone())))?;
                    } else {
                        view.cancelled(detail.clone(), now);
                    }
                    self.fold(index, view);
                }
                self.settle_group(plan, now);
            }
            Change::Resume | Change::Retry => {
                let Phase::Paused { uncertain } = self.phase else {
                    return Err("Only a paused run can resume.".into());
                };
                if uncertain && matches!(change, Change::Retry) {
                    return Err(
                        "Delivery is unconfirmed. Use Resume to check the original receipt.".into(),
                    );
                }
                // A lane that may still run keeps the places. Otherwise take them back first.
                if !uncertain && self.return_detail(plan).is_some() {
                    self.phase = Phase::Queue { returning: true };
                } else {
                    self.resume_lanes(plan, now)?;
                }
            }
            Change::Deliver { .. } | Change::Signal { .. } | Change::Withdraw { .. } => {
                return Err(STALE.into());
            }
            Change::Forget => return Err("Cancel the active run before removing it.".into()),
        }
        Ok(())
    }

    /// Recheck each unconfirmed lane and repeat each failed one.
    pub(super) fn resume_lanes(&mut self, plan: &Definition, now: Timestamp) -> Result<(), String> {
        for index in 0..self.lanes.len() {
            let Phase::Paused { uncertain } = self.lanes[index].phase else {
                continue;
            };
            let (mut view, view_plan) = self.lane_view(plan, index)?;
            if uncertain {
                view.recheck_delivery(None)?;
            } else {
                view.reopen(now)?;
                view.repeat(&view_plan, now)?;
            }
            self.fold(index, view);
        }
        self.phase = Phase::Group;
        self.settle_group(plan, now);
        Ok(())
    }

    /// Pause the step a checkpoint that didn't fit was for. Once sent, an agent
    /// can only be reconciled through its receipt. Without a lane, refail the
    /// failed lanes so a timed resume doesn't spin.
    pub(super) fn halt(
        &mut self,
        plan: Option<&Definition>,
        lane: Option<usize>,
        detail: &str,
        now: Timestamp,
    ) -> Result<(), String> {
        if self.lanes.is_empty() {
            self.fail(detail, matches!(self.phase, Phase::Agent { .. }), now);
            return Ok(());
        }
        let plan = plan.ok_or(STALE)?;
        let lanes: Vec<usize> = match lane {
            Some(index) => vec![index],
            None => (0..self.lanes.len())
                .filter(|&index| self.lanes[index].failed())
                .collect(),
        };
        // The run pauses once even when several members hit the same limit.
        let pauses = self.pauses;
        for index in lanes {
            let (mut view, _) = self.lane_view(plan, index)?;
            view.pauses = pauses;
            let uncertain = matches!(
                view.phase,
                Phase::Agent { .. } | Phase::Paused { uncertain: true }
            );
            view.fail(detail, uncertain, now);
            self.fold(index, view);
        }
        self.phase = Phase::Group;
        self.settle_group(plan, now);
        Ok(())
    }

    /// The failed steps a timed resume would repeat, with their plan steps.
    pub(super) fn failed_steps<'a>(
        &'a self,
        plan: &'a Definition,
    ) -> Vec<(&'a StepRecord, &'a Step)> {
        if self.lanes.is_empty() {
            return self
                .steps
                .last()
                .and_then(|record| Some((record, plan.steps.get(self.steps.len() - 1)?)))
                .into_iter()
                .collect();
        }
        let Ok(group) = self.group(plan) else {
            return Vec::new();
        };
        self.lanes
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane.failed())
            .filter_map(|(index, lane)| {
                let record = lane.steps.last()?;
                let at = group.range(index).start + lane.steps.len() - 1;
                Some((record, plan.steps.get(at)?))
            })
            .collect()
    }

    fn valid_lane(&self, plan: &Definition, index: usize) -> bool {
        let lane = &self.lanes[index];
        if !lane.started() {
            return matches!(lane.phase, Phase::Ready);
        }
        if !matches!(
            lane.phase,
            Phase::Ready
                | Phase::Agent { .. }
                | Phase::Retry { .. }
                | Phase::Paused { .. }
                | Phase::Completed
                | Phase::Cancelled(_)
        ) {
            return false;
        }
        let Ok((view, view_plan)) = self.lane_view(plan, index) else {
            return false;
        };
        !lane.steps.iter().any(StepRecord::malformed)
            && view.valid_outputs(&view_plan)
            && view.valid_cursor(Some(&view_plan))
    }

    /// A saved group must be one the machine could have left. Only started
    /// lanes inside the limit, a run phase that matches its lanes, and lanes
    /// that are each a valid linear checkpoint.
    pub(super) fn valid_group(&self, book: &Book, plan: Option<&Definition>) -> bool {
        let lanes = &self.lanes;
        let flying = lanes.iter().any(Lane::flying);
        let failed = lanes.iter().any(Lane::failed);
        let cancelled = lanes.iter().any(Lane::cancelled);
        let unconfirmed = lanes
            .iter()
            .any(|lane| matches!(lane.phase, Phase::Paused { uncertain: true }));
        let finished = |lane: &Lane| {
            !lane.started() || matches!(lane.phase, Phase::Completed | Phase::Cancelled(_))
        };
        let phase = match &self.phase {
            Phase::Group => {
                !lanes
                    .iter()
                    .all(|lane| matches!(lane.phase, Phase::Completed))
                    && (flying || !failed)
                    && (!cancelled
                        || lanes.iter().all(|lane| {
                            !lane.flying()
                                || matches!(
                                    lane.phase,
                                    Phase::Agent {
                                        stop: Some(Interrupt::Cancel(_)),
                                        ..
                                    }
                                )
                        }))
            }
            Phase::Paused { uncertain } => {
                !flying && !cancelled && failed && *uncertain == unconfirmed
            }
            Phase::Queue { returning: true } => {
                !flying
                    && !cancelled
                    && failed
                    && !unconfirmed
                    && plan.is_some_and(|plan| self.return_detail(plan).is_some())
            }
            Phase::Cancelled(_) => cancelled && lanes.iter().all(finished),
            _ => false,
        };
        if !self.parallel
            || !phase
            || self
                .steps
                .iter()
                .any(|step| step.status != StepStatus::Completed)
        {
            return false;
        }
        // An ended run may outlive its definition.
        let Some(plan) = plan else {
            return self.phase.status().ended()
                && lanes
                    .iter()
                    .all(|lane| !lane.steps.iter().any(StepRecord::malformed));
        };
        let Ok(group) = self.group(plan) else {
            return false;
        };
        plan.steps.len() == self.total
            && self
                .steps
                .iter()
                .zip(&plan.steps)
                .all(|(record, step)| record.name == step.name() && record.kind == step.kind())
            && (self.phase.status().ended() || self.valid_scope(book, plan))
            && lanes.iter().filter(|lane| lane.open()).count() <= group.limit
            && (0..lanes.len()).all(|index| self.valid_lane(plan, index))
    }
}

impl Book {
    pub(super) fn has_lanes(&self, plan: &Definition) -> bool {
        !plan.groups().is_empty()
            || self
                .children(plan)
                .is_ok_and(|children| children.iter().any(|child| !child.groups().is_empty()))
    }

    /// What an approval says about agents that run at the same time.
    pub(super) fn side_by_side(&self, plan: &Definition) -> String {
        let mut most = 0;
        let mut shared = Vec::new();
        let children = self.children(plan).unwrap_or_default();
        for def in std::iter::once(plan).chain(children) {
            for group in def.groups() {
                let agents: Vec<(&str, bool)> = (0..group.lanes)
                    .filter_map(|lane| match &def.steps[group.range(lane)][0] {
                        Step::Agent { name, worktree, .. } => Some((name.as_str(), *worktree)),
                        _ => None,
                    })
                    .collect();
                most = agents
                    .len()
                    .min(group.limit)
                    .min(super::dispatch::CONCURRENT)
                    .max(most);
                let folder: Vec<&str> = agents
                    .iter()
                    .filter(|(_, worktree)| !worktree)
                    .map(|(name, _)| *name)
                    .collect();
                if folder.len() > 1 {
                    shared.push(folder.join(", "));
                }
            }
        }
        if most < 2 {
            return String::new();
        }
        let mut text = format!(" Up to {most} agent steps run at the same time.");
        for names in shared {
            text.push_str(&format!(
                " {names} can work in the project folder at the same time."
            ));
        }
        text
    }
}
