//! Resolve one run before subscribing. A queue receipt stays valid when
//! its message starts a turn, is steered into one, or is cancelled.
use super::{Reply, Thread, ThreadHandle, Visibility, independent, questions, tasks, timeline};
use crate::{
    history::{Delivered, LaunchOutput},
    thread::{Queue, State},
};
use serde_json::json;

const MISSING: &str = "That run is not available in this thread.";

enum Target {
    Turn(usize, Option<u64>),
    Delivery(String),
}

#[derive(PartialEq)]
enum Progress {
    Pending,
    NeedsInput,
    Done,
}

impl Target {
    fn turn(t: &Thread, index: usize) -> Self {
        Self::Turn(index, t.record().session.turn_revision(index))
    }

    fn find(t: &Thread, run: &str) -> Option<Self> {
        if run.contains(':') {
            return t.record().turn_for_run(run).map(|n| Self::turn(t, n));
        }
        // Only hash delivery IDs once. Streamed text wakes the watcher often.
        let deliveries = t
            .record()
            .deliveries
            .iter()
            .filter(|d| d.asked == Delivered::Queued)
            .map(|d| d.id.as_str());
        t.queue()
            .prompts()
            .filter_map(|(id, _)| id)
            .chain(deliveries.rev())
            .find(|id| Queue::delivery_run(id) == run)
            .map(|id| Self::Delivery(id.to_owned()))
    }

    fn status(&self, t: &Thread) -> Result<&'static str, &'static str> {
        if !t.shares_history() && self.output(t).is_some() {
            return Err(MISSING);
        }
        let n = match self {
            Self::Turn(n, revision) => {
                if t.record().session.turn_revision(*n) != *revision {
                    return Err(MISSING);
                }
                *n
            }
            Self::Delivery(id) => {
                if t.queue().prompts().any(|(q, _)| q == Some(id)) {
                    return Ok("queued");
                }
                let delivery = t
                    .record()
                    .deliveries
                    .iter()
                    .rev()
                    .find(|d| d.id == *id)
                    .ok_or(MISSING)?;
                if delivery.cancelled {
                    return Ok("cancelled");
                }
                delivery.turn.ok_or(super::super::UNKNOWN)?
            }
        };
        let turn = t.record().session.turns().get(n).ok_or(MISSING)?;
        if t.saving_reply() == Some(n) {
            return Ok("running");
        }
        let waiting = n + 1 == t.record().turn_count() && t.state() == State::Waiting;
        Ok(timeline::run_status(&turn.state, waiting))
    }

    fn output<'a>(&self, t: &'a Thread) -> Option<&'a LaunchOutput> {
        match self {
            Self::Turn(n, _) => t.record().output_for(*n),
            Self::Delivery(_) => None,
        }
    }

    fn progress(&self, t: &Thread, status: &str, settle: bool, until_output: bool) -> Progress {
        let owes_output = until_output
            && status == "completed"
            && self.output(t).is_some_and(|r| r.json().is_none());
        match status {
            "cancelled" if matches!(self, Self::Delivery(_)) => Progress::Done,
            "waiting" => Progress::NeedsInput,
            _ if (settle || owes_output) && t.display_state() == State::Waiting => {
                Progress::NeedsInput
            }
            "queued" | "running" => Progress::Pending,
            _ if owes_output || (settle && t.has_unsettled_work()) => Progress::Pending,
            _ => Progress::Done,
        }
    }
}

pub(super) fn wait(
    parent: &ThreadHandle,
    key: &str,
    id: &str,
    run: Option<&str>,
    ms: u64,
    settle: bool,
    until_output: bool,
) -> Result<Reply, String> {
    let (handle, child) = match tasks::child(parent, id) {
        Ok(h) => (h, true),
        Err(_) => (independent::find(parent, id, false)?, false),
    };
    let _ = handle.opened().recv_blocking();
    independent::actor(parent, key)?;
    let initial = if (settle || until_output) && run.is_none() {
        handle.read(|t| {
            t.record()
                .turn_count()
                .checked_sub(1)
                .map(|n| t.record().run_id(n))
        })
    } else {
        None
    };
    let run = run.or(initial.as_deref());
    let selected = run
        .map(|r| handle.read(|t| Target::find(t, r)).ok_or(MISSING))
        .transpose()?;
    let busy = |t: &Thread| match &selected {
        Some(target) => target.status(t).is_ok_and(|status| {
            target.progress(t, status, settle, until_output) == Progress::Pending
        }),
        None => (t.at_work() || t.saving_reply().is_some()) && t.state() != State::Waiting,
    };
    let expired = tasks::wait_while(&handle, ms, busy)?;
    independent::actor(parent, key)?;
    let (mut value, timed_out, result_json) = if let Some(target) = selected.as_ref() {
        handle
            .read_open(|t| {
                let record = t.record();
                let allowed = if child {
                    tasks::shared_with(t, parent)
                } else {
                    independent::owned(parent, t, false).is_some()
                };
                if !allowed
                    || record.visibility == Visibility::Archived
                    || record.board_agent().is_some()
                {
                    return Err(MISSING);
                }
                let status = target.status(t)?;
                let requested = target.output(t);
                let progress = target.progress(t, status, settle, until_output);
                let mut result = json!({
                    "threadId": id, "runId": run, "status": status,
                    "link": independent::link(&parent.slot.space, id)
                });
                if child {
                    result["taskId"] = json!(id);
                }
                if settle && status == "cancelled" && matches!(target, Target::Delivery(_)) {
                    result["resultRun"] = json!({"runId":run, "status":status});
                } else if progress == Progress::NeedsInput {
                    result["pendingQuestionRequestIds"] =
                        json!(questions::pending_ids(parent, key, t));
                } else if settle
                    && progress == Progress::Done
                    && let Some(n) = record.turn_count().checked_sub(1)
                {
                    result["resultRun"] = json!({
                        "runId":record.run_id(n), "status":Target::turn(t, n).status(t)?
                    });
                }
                Ok((
                    result,
                    expired && progress == Progress::Pending,
                    requested.and_then(LaunchOutput::json).map(str::to_owned),
                ))
            })
            .ok_or(MISSING)??
    } else {
        let Reply::Tool(result) =
            timeline::Read::latest(id, if child { 2 } else { 10 }).run(parent, key)?
        else {
            unreachable!()
        };
        let output = handle
            .read_open(|t| {
                let record = t.record();
                let turn = record.deliveries.first()?.turn?;
                let json = record.output_for(turn)?.json()?;
                (t.shares_history()
                    && independent::owned(parent, t, false).is_some()
                    && result["runId"] == record.run_id(turn))
                .then(|| json.to_owned())
            })
            .flatten();
        (result, expired && handle.read(busy), output)
    };
    if let Some(json) = result_json {
        value["output"] = serde_json::from_str(&json).map_err(|_| super::super::UNKNOWN)?;
    }
    value["timedOut"] = json!(timed_out);
    if timed_out {
        value["waitTimedOut"] = json!(true);
        if child {
            value["next"] = json!(
                "The task is still running. Continue other work or end this turn. Completion wakes this thread."
            );
        }
    }
    independent::actor(parent, key)?;
    Ok(Reply::Tool(value))
}
