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
    /// What waited when the thread was last saved. Its reply is over, so
    /// nothing goes out until the user says so.
    pub(super) fn left(messages: VecDeque<Submission>) -> Self {
        Self {
            paused: !messages.is_empty(),
            messages,
            ..Self::default()
        }
    }

    pub(super) fn messages(&self) -> &VecDeque<Submission> {
        &self.messages
    }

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

    /// Globe stopped as the next prompt went out, so the agent may have it.
    pub fn may_have_gone(&self) -> bool {
        !self.sending && self.messages.front().is_some_and(|next| next.leaving)
    }

    /// The first line of the next prompt.
    pub fn preview(&self) -> Option<&str> {
        self.messages.front().map(Submission::preview)
    }

    /// What each waiting prompt is called, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.messages.iter().map(|next| next.name.as_str())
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

    /// Shows the queue of a thread on another computer: the text of each prompt,
    /// and its name if that computer gives them names.
    pub(super) fn show_queue(
        &mut self,
        catalog: &Catalog,
        paused: bool,
        prompts: Vec<(Option<String>, String)>,
    ) {
        let shown = |(name, text): (Option<String>, String)| {
            let mut shown = Submission::new(self, catalog, text);
            shown.name = name.unwrap_or(shown.name);
            shown
        };
        let messages: VecDeque<_> = prompts.into_iter().map(shown).collect();
        // A button that was drawn beside another prompt must not act on this one.
        let next = messages.front().map(|next| &next.name);
        let left = self
            .queue
            .names()
            .next()
            .is_some_and(|first| next.is_none_or(|next| next != first));
        self.queue = Queue {
            messages,
            paused,
            taken: self.queue.taken.saturating_add(usize::from(left)),
            sending: false,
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
        self.save();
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
        if let Some(next) = self.queue.messages.front_mut() {
            next.leaving = true;
        }
        let sent = self.send_prompt(catalog, next);
        if !self.busy() {
            self.pause_queue();
        }
        sent
    }

    pub(super) fn pause_queue(&mut self) {
        self.queue.paused = true;
        // The agent's writer says when it has a prompt, so this one didn't go.
        if std::mem::take(&mut self.queue.sending)
            && let Some(next) = self.queue.messages.front_mut()
        {
            next.leaving = false;
            self.dirty = true;
        }
    }

    pub(super) fn acknowledge_queued(&mut self, text: &str) -> bool {
        if self.queue.sending && self.queue.messages.front().is_some_and(|m| m.is(text)) {
            self.queue.pop();
            self.queue.sending = false;
            self.dirty = true;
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
        self.save();
        Ok(next.into_draft())
    }

    /// Drops the prompt with this name, wherever it waits.
    pub fn remove_queued(&mut self, name: &str) -> Result<(), Refusal> {
        let at = self.queue.names().position(|held| held == name);
        match at {
            None => return Err(Refusal::NothingQueued),
            Some(0) if self.queue.sending => return Err(Refusal::Sending),
            Some(0) => drop(self.queue.pop()),
            Some(at) => drop(self.queue.messages.remove(at)),
        }
        self.save();
        Ok(())
    }
}
