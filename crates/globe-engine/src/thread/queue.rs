//! Prompts written during a reply. They go out one at a time, while each reply ends well.

use super::{Effect, Refusal, Thread, submission::Submission};
use crate::{
    history::{Delivered, Delivery},
    models::Catalog,
};
use globe_core::session::{Command, Decision, Status};
use serde::{Deserialize, Serialize, Serializer};
use std::collections::VecDeque;

/// Saved with the thread. A saved queue is paused when it loads, so that a
/// restart never sends anything by itself.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "VecDeque<Submission>")]
pub struct Queue {
    messages: VecDeque<Submission>,
    /// How many messages have left the front, which tells the first ones apart.
    taken: usize,
    pub(super) sending: bool,
    pub(super) paused: bool,
}

/// The part of a [`Queue`] that isn't saved, as a copy of the thread needs it.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Course {
    taken: usize,
    sending: bool,
    paused: bool,
}

impl From<VecDeque<Submission>> for Queue {
    fn from(messages: VecDeque<Submission>) -> Self {
        Self {
            messages,
            paused: true,
            ..Self::default()
        }
    }
}

impl Serialize for Queue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.messages.serialize(serializer)
    }
}

impl Queue {
    /// Takes the change id off a prompt that was already on its way when it was
    /// saved. That id never sends again, and the text waits for the person at
    /// the computer to decide.
    pub(crate) fn release(&mut self, deliveries: &[Delivery]) {
        for message in &mut self.messages {
            message
                .id
                .take_if(|(id, _)| deliveries.iter().any(|d| d.id == *id));
        }
    }

    pub(super) fn course(&self) -> Course {
        Course {
            taken: self.taken,
            sending: self.sending,
            paused: self.paused,
        }
    }

    pub(super) fn set_course(&mut self, course: Course) {
        self.taken = course.taken;
        self.sending = course.sending;
        self.paused = course.paused;
    }

    pub(crate) fn same_prompts(&self, other: &Self) -> bool {
        self.messages == other.messages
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
        &self.record.queue
    }

    pub fn can_queue(&self) -> bool {
        self.queue_refusal().is_none()
    }

    fn queue_refusal(&self) -> Option<Refusal> {
        if self.preparing.is_some() {
            Some(Refusal::Busy)
        } else if self.stopping {
            Some(Refusal::Stopping)
        } else if self.record.queue.sending {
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
        } else if !matches!(
            self.record.session.status(),
            Status::Working | Status::WaitingOnUser
        ) {
            Some(Refusal::Idle)
        } else {
            None
        }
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
        if self.record.queue.messages.is_empty() {
            self.record.queue.paused = false;
        }
        let mut next = Submission::new(self, catalog, text.to_owned());
        next.id = id;
        self.record.queue.messages.push_back(next);
        // The same save takes the text out of the draft.
        if self.record.draft == text {
            self.record.draft.clear();
        }
        self.save();
        self.effects.push(Effect::Taken { queued: true });
        Ok(())
    }

    /// Whether the next queued prompt would still go where it was written to go.
    pub fn next_matches(&self, catalog: &Catalog) -> bool {
        let next = self.record.queue.messages.front();
        next.is_some_and(|next| next.matches(self, catalog))
    }

    /// Lets a paused queue go on.
    pub fn resume_queue(&mut self, catalog: &Catalog) -> Result<(), Refusal> {
        self.record.queue.paused = false;
        self.error = None;
        self.advance(catalog)
    }

    pub(super) fn advance(&mut self, catalog: &Catalog) -> Result<(), Refusal> {
        let Some(next) = self.record.queue.messages.front() else {
            return Err(Refusal::NothingQueued);
        };
        let refusal = if self.record.queue.paused {
            Some(Refusal::Paused)
        } else if self.record.queue.sending {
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
            self.record.queue.paused = true;
            return Err(refusal);
        }
        let next = next.clone();
        self.record.queue.sending = true;
        if let Some(next) = self.record.queue.messages.front_mut() {
            next.leaving = true;
        }
        let sent = self.send_prompt(catalog, next);
        if !self.busy() {
            self.pause_queue();
        }
        sent
    }

    pub(super) fn pause_queue(&mut self) {
        let queue = &mut self.record.queue;
        queue.paused = true;
        // The agent's writer says when it has a prompt, so this one didn't go.
        if std::mem::take(&mut queue.sending)
            && let Some(next) = queue.messages.front_mut()
        {
            next.leaving = false;
            self.dirty = true;
        }
    }

    pub(super) fn acknowledge_queued(&mut self, text: &str) -> bool {
        if self.record.queue.sending
            && self
                .record
                .queue
                .messages
                .front()
                .is_some_and(|m| m.is(text))
        {
            self.record.queue.pop();
            self.record.queue.sending = false;
            self.dirty = true;
            return true;
        }
        false
    }

    /// Takes the next prompt back, to be edited.
    pub fn take_queued(&mut self) -> Result<String, Refusal> {
        if self.record.queue.sending {
            return Err(Refusal::Sending);
        }
        let next = self.record.queue.pop().ok_or(Refusal::NothingQueued)?;
        self.record.queue.paused = true;
        let text = next.into_draft();
        // The owner puts the text where the cursor is and keeps that draft. Until
        // then this one has it, because the owner can be a process that dies.
        let draft = &mut self.record.draft;
        if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
            draft.push(' ');
        }
        draft.push_str(&text);
        self.dirty = true;
        Ok(text)
    }

    pub fn remove_queued(&mut self) -> Result<(), Refusal> {
        if self.record.queue.sending {
            return Err(Refusal::Sending);
        }
        self.record.queue.pop().ok_or(Refusal::NothingQueued)?;
        self.save();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Queue, Submission, Thread};
    use crate::{
        history::{Delivered, Delivery, Record},
        models::{Catalog, Model},
    };

    #[test]
    fn an_id_that_was_on_its_way_never_sends_again_after_a_restart() {
        let record = Record::new("/a/globe".into());
        let thread = Thread::new(record, None, Model::default());
        let mut queue = Queue::default();
        for id in ["went", "waits"] {
            let mut next = Submission::new(&thread, &Catalog::loading(), format!("It {id}"));
            next.id = Some((id.into(), Delivered::Queued));
            queue.messages.push_back(next);
        }
        let saved = serde_json::to_string(&queue).unwrap();
        let mut loaded: Queue = serde_json::from_str(&saved).unwrap();
        loaded.release(&[Delivery {
            id: "went".into(),
            turn: None,
            asked: Delivered::Queued,
        }]);
        assert!(loaded.paused());
        let prompts: Vec<_> = loaded.prompts().collect();
        assert_eq!(prompts, [(None, "It went"), (Some("waits"), "It waits")]);
    }
}
