//! Prompts written during a reply. They go out one at a time, while each reply ends well.

use super::{Effect, Refusal, State, Thread, submission::Submission};
use crate::{history::Delivered, models::Catalog};
use globe_core::session::{Command, Decision, Status};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Queue {
    messages: VecDeque<Submission>,
    /// How many messages have left the front, which tells the first ones apart.
    taken: usize,
    pub(super) sending: bool,
    pub(super) paused: bool,
}

impl Queue {
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn taken(&self) -> usize {
        self.taken
    }

    /// The first prompt is on its way to the agent.
    pub fn sending(&self) -> bool {
        self.sending
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// The first line of the next prompt.
    pub fn preview(&self) -> Option<&str> {
        self.messages.front().map(Submission::preview)
    }

    /// Every waiting prompt, with the change id of a remote client's.
    pub fn prompts(&self) -> impl Iterator<Item = (Option<&str>, &str)> {
        self.messages.iter().map(Submission::entry)
    }

    fn pop(&mut self) -> Option<Submission> {
        let next = self.messages.pop_front()?;
        self.taken = self.taken.saturating_add(1);
        Some(next)
    }
}

impl Thread {
    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    pub fn can_queue(&self) -> bool {
        self.queue_refusal().is_none()
    }

    pub(super) fn queue_refusal(&self) -> Option<Refusal> {
        if self.preparing.is_some() {
            Some(Refusal::Busy)
        } else if self.stopping {
            Some(Refusal::Stopping)
        } else if self.queue.sending {
            Some(Refusal::Sending)
        } else if matches!(
            // The draft may be on its way to the agent as the reason for this decline.
            self.pending,
            Some(Command::Answer {
                decision: Decision::Deny { .. },
                ..
            })
        ) {
            Some(Refusal::Answering)
        } else if !self.replying() {
            Some(Refusal::Idle)
        } else {
            None
        }
    }

    fn replying(&self) -> bool {
        match &self.far {
            Some(far) => matches!(far.state, State::Running | State::Waiting),
            None => matches!(
                self.record.session.status(),
                Status::Working | Status::WaitingOnUser
            ),
        }
    }

    /// Shows the queue of a thread on another computer.
    pub(super) fn show_queue(&mut self, catalog: &Catalog, paused: bool, prompts: Vec<String>) {
        let shown = |text| Submission::new(self, catalog, text);
        self.queue = Queue {
            messages: prompts.into_iter().map(shown).collect(),
            paused,
            ..Queue::default()
        };
    }

    /// Adds a follow-up to the running reply.
    pub fn enqueue(&mut self, catalog: &Catalog, text: &str) -> Result<(), Refusal> {
        self.enqueue_as(catalog, text, None)
    }

    pub(super) fn enqueue_as(
        &mut self,
        catalog: &Catalog,
        text: &str,
        id: Option<(String, Delivered)>,
    ) -> Result<(), Refusal> {
        if self.retiring {
            return Err(Refusal::Held);
        }
        if let Some(refusal) = self.queue_refusal() {
            return Err(refusal);
        }
        if text.trim().is_empty() {
            return Err(Refusal::Empty);
        }
        if self.queue.messages.is_empty() {
            self.queue.paused = false;
        }
        let mut next = Submission::new(self, catalog, text.to_owned());
        next.id = id;
        self.queue.messages.push_back(next);
        self.effects.push(Effect::Taken { queued: true });
        Ok(())
    }

    /// Whether the next queued prompt would still go where it was written to go.
    pub fn next_matches(&self, catalog: &Catalog) -> bool {
        let next = self.queue.messages.front();
        next.is_some_and(|next| next.matches(self, catalog))
    }

    /// Lets a paused queue go on.
    pub fn resume_queue(&mut self, catalog: &Catalog) -> Result<(), Refusal> {
        self.queue.paused = false;
        self.error = None;
        self.advance(catalog)
    }

    pub(super) fn advance(&mut self, catalog: &Catalog) -> Result<(), Refusal> {
        let Some(next) = self.queue.messages.front() else {
            return Err(Refusal::NothingQueued);
        };
        let refusal = if self.queue.paused {
            Some(Refusal::Paused)
        } else if self.queue.sending {
            Some(Refusal::Sending)
        } else if self.busy() {
            Some(Refusal::Busy)
        } else if self.archived() {
            Some(Refusal::Archived)
        } else if self.held() {
            Some(Refusal::Held)
        } else if let Some(error) = &self.error {
            Some(Refusal::Failed(error.clone()))
        } else if self.save_error {
            Some(Refusal::Failed("Couldn’t save thread.".into()))
        } else if !next.matches(self, catalog) {
            Some(Refusal::SettingsChanged)
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.queue.paused = true;
            return Err(refusal);
        }
        let next = next.clone();
        self.queue.sending = true;
        let sent = self.send_prompt(catalog, next);
        if !self.busy() {
            self.pause_queue();
        }
        sent
    }

    pub(super) fn pause_queue(&mut self) {
        self.queue.paused = true;
        self.queue.sending = false;
    }

    pub(super) fn acknowledge_queued(&mut self, text: &str) -> bool {
        if self.queue.sending && self.queue.messages.front().is_some_and(|m| m.is(text)) {
            self.queue.pop();
            self.queue.sending = false;
            return true;
        }
        false
    }

    /// Takes the next prompt back, to be edited.
    pub fn take_queued(&mut self) -> Result<String, Refusal> {
        if self.queue.sending {
            return Err(Refusal::Sending);
        }
        let next = self.queue.pop().ok_or(Refusal::NothingQueued)?;
        self.queue.paused = true;
        Ok(next.into_draft())
    }

    pub fn remove_queued(&mut self) -> Result<(), Refusal> {
        if self.queue.sending {
            return Err(Refusal::Sending);
        }
        self.queue.pop().map(drop).ok_or(Refusal::NothingQueued)
    }
}
