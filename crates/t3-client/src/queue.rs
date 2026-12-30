//! A pending message and its run can arrive in either order on the thread stream.
use crate::{Error, Message, Steering, SteeringTarget, Thread, ThreadSummary};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Eq, PartialEq, Hash)]
pub struct Queued {
    pub id: String,
    pub message: Arc<Message>,
    pub position: Option<usize>,
    pub held: bool,
}

#[derive(Clone)]
pub enum QueueChange {
    Edit { run: String, text: String },
    Cancel(String),
    Start(String),
    MoveBefore { run: String, before: Option<String> },
    Steer { run: String, target: SteeringTarget },
}

impl Thread {
    pub fn can_start_queue(&self, summary: &ThreadSummary) -> bool {
        summary.id == self.id
            && summary.active_run_id.is_none()
            && matches!(summary.status.as_str(), "interrupted" | "completed")
            && !summary.latest_run_stop_requested
            && self.can_reorder_queue()
            && self.queue.iter().all(|row| row.held)
            && self.questions.is_empty()
            && self.approvals.is_empty()
    }

    pub fn can_reorder_queue(&self) -> bool {
        !self.queue.is_empty()
            && self
                .queue
                .iter()
                .enumerate()
                .all(|(i, row)| row.position == Some(i + 1))
    }
}

impl QueueChange {
    pub(super) fn payload(
        self,
        view: &Thread,
        summary: &ThreadSummary,
        command_id: &str,
    ) -> Result<Value, Error> {
        let lookup = |id: &str| {
            view.queue
                .iter()
                .find(|row| row.id == id)
                .ok_or(Error::StaleSelection)
        };
        let mut payload = match self {
            Self::Edit { run, text } => {
                lookup(&run)?;
                if text.trim().is_empty()
                    || text.contains('\0')
                    || text.trim_start().starts_with('/')
                {
                    return Err(Error::InvalidCommand);
                }
                json!({"type":"queued-run.edit","runId":run,"text":text})
            }
            Self::Cancel(run) => {
                lookup(&run)?;
                json!({"type":"queued-run.cancel","runId":run})
            }
            Self::Start(run) => {
                if !view.can_start_queue(summary) || lookup(&run)?.position != Some(1) {
                    return Err(Error::StaleSelection);
                }
                json!({"type":"queued-run.start","runId":run})
            }
            Self::MoveBefore { run, before } => {
                lookup(&run)?;
                if !view.can_reorder_queue() || before.as_ref() == Some(&run) {
                    return Err(Error::InvalidCommand);
                }
                if let Some(next) = &before {
                    lookup(next)?;
                }
                json!({"type":"queued-run.reorder","runId":run,"beforeRunId":before})
            }
            Self::Steer { run, target } => {
                let row = lookup(&run)?;
                if !view.can_reorder_queue()
                    || row.position != Some(1)
                    || row.held
                    || view
                        .steering_target(
                            summary,
                            Steering::Live,
                            !row.message.attachments.is_empty(),
                        )
                        .as_ref()
                        != Some(&target)
                {
                    return Err(Error::StaleSelection);
                }
                json!({"type":"queued-message.promote-to-steer","queuedRunId":run,"targetRunId":target.run_id})
            }
        };
        payload["commandId"] = json!(command_id);
        payload["threadId"] = json!(summary.id);
        Ok(payload)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Run {
    id: String,
    thread_id: String,
    user_message_id: String,
    status: String,
    started_at: Option<String>,
    queue_position: Option<usize>,
    #[serde(default)]
    queue_held: bool,
    #[serde(default)]
    explicit_queue: bool,
}

impl Run {
    pub(super) fn rollback(&self) -> Option<(&str, &str)> {
        (self.status == "rolled_back").then_some((&self.id, &self.user_message_id))
    }

    fn cancelled_before_start(&self) -> bool {
        self.status == "cancelled" && self.started_at.is_none()
    }

    fn queued(&self) -> bool {
        self.status == "queued" && (self.explicit_queue || self.queue_position.is_some())
    }

    fn attach(self, message: Arc<Message>) -> Result<Arc<Queued>, Error> {
        if message.role != "user"
            || message.run_id.as_ref().is_some_and(|id| *id != self.id)
            || self.user_message_id != message.id
            || self.thread_id != message.thread_id
            || self.queue_position == Some(0)
            || self.id.is_empty()
        {
            return Err(Error::Protocol);
        }
        Ok(Arc::new(Queued {
            id: self.id,
            message,
            position: self.queue_position,
            held: self.queue_held,
        }))
    }
}

#[derive(Default)]
pub(super) struct Pending {
    waiting: HashMap<String, Run>,
}

impl Pending {
    pub fn snapshot(&mut self, view: &mut Thread, runs: Vec<Run>) -> Result<(), Error> {
        self.waiting.clear();
        view.queue.clear();
        let mut cancelled = HashSet::new();
        for run in runs {
            if run.thread_id != view.id {
                return Err(Error::Protocol);
            }
            if run.cancelled_before_start() {
                cancelled.insert(run.id);
            } else if run.queued()
                && self
                    .waiting
                    .insert(run.user_message_id.clone(), run)
                    .is_some()
            {
                return Err(Error::Protocol);
            }
        }
        // Promotion cancels the queued run and reuses its message ID on
        // the live run. Hide the old run only.
        if !cancelled.is_empty() {
            view.messages.retain(|m| {
                m.thread_id != view.id || m.run_id.as_ref().is_none_or(|id| !cancelled.contains(id))
            });
        }
        if !self.waiting.is_empty() {
            for message in std::mem::take(&mut view.messages) {
                if message.thread_id == view.id
                    && let Some(run) = self.waiting.remove(&message.id)
                {
                    view.queue.push(run.attach(message)?);
                } else {
                    view.messages.push(message);
                }
            }
            view.queue.sort_by_key(|row| row.position);
        }
        Ok(())
    }

    pub fn message(&mut self, view: &mut Thread, message: &Message) -> Result<bool, Error> {
        if let Some(run) = self.waiting.remove(&message.id) {
            view.queue.push(run.attach(Arc::new(message.clone()))?);
            view.queue.sort_by_key(|row| row.position);
            return Ok(true);
        }
        if let Some(row) = view
            .queue
            .iter_mut()
            .find(|row| row.message.id == message.id)
        {
            if message.role != "user" || message.run_id.as_ref().is_some_and(|id| *id != row.id) {
                return Err(Error::Protocol);
            }
            Arc::make_mut(row).message = Arc::new(message.clone());
            return Ok(true);
        }
        Ok(false)
    }

    pub fn run(&mut self, view: &mut Thread, run: Run) -> Result<bool, Error> {
        if run.thread_id != view.id {
            return Err(Error::Protocol);
        }
        self.waiting.remove(&run.user_message_id);
        let old = view
            .queue
            .iter()
            .position(|row| row.id == run.id)
            .map(|i| view.queue.remove(i));
        if run.cancelled_before_start() {
            let len = view.messages.len();
            view.messages
                .retain(|m| m.thread_id != view.id || m.run_id.as_ref() != Some(&run.id));
            return Ok(old.is_some() || len != view.messages.len());
        }
        if !run.queued() {
            let Some(row) = old else { return Ok(false) };
            if !matches!(run.status.as_str(), "cancelled" | "rolled_back") {
                view.messages.push(row.message.clone());
            }
            return Ok(true);
        }
        let message = old.map(|row| row.message.clone()).or_else(|| {
            view.messages
                .iter()
                .position(|m| m.thread_id == view.id && m.id == run.user_message_id)
                .map(|i| view.messages.remove(i))
        });
        if let Some(message) = message {
            view.queue.push(run.attach(message)?);
            view.queue.sort_by_key(|row| row.position);
        } else {
            self.waiting.insert(run.user_message_id.clone(), run);
        }
        Ok(true)
    }
}
