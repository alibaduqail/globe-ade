//! Prompts written during a reply. They go out one at a time, while each reply ends well.

use super::{Effect, Message, Refusal, Thread, checkout::Preparation, submission::Submission};
use crate::{
    history::{Delivered, Delivery, Visibility, millis},
    models::{Catalog, Model},
};
use globe_core::{
    runtime::Permissions,
    session::{Command, Decision, Outcome, Picture, Status, TurnState},
};
use serde::{Deserialize, Serialize, Serializer};
use std::collections::VecDeque;
use std::time::SystemTime;

mod management;
pub use management::QueueChange;
mod steer;

/// A queued reason for declining a request has no delivery ID. Only the
/// composer can consume the desktop draft, even when a client sends the same text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptSource {
    Composer,
    Client,
}

/// Saved with the thread. A saved queue is paused when it loads, so that a
/// restart never sends anything by itself.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "VecDeque<Submission>")]
pub struct Queue {
    messages: VecDeque<Waiting>,
    /// The number of the next message to join.
    next: usize,
    pub(super) sending: bool,
    /// The first message was on its way once before, when Globe stopped, so the agent
    /// may have it. A try that is refused changes nothing about that.
    left_before: bool,
    pub(super) paused: bool,
    /// Only this interruption, while its exact message still leads, can advance the queue.
    after_interrupt: Option<usize>,
    /// Supplied by the active provider and never restored after a restart.
    pub(super) live_turn: Option<String>,
    /// Until the provider confirms or declines the input for this turn.
    steering: Option<(String, Message)>,
    /// The message being rewritten. The ones before it still go out, and it
    /// waits for the new words.
    held: Option<usize>,
}

#[derive(Clone, Debug)]
struct Waiting {
    /// Stays the same wherever the message moves in the queue.
    number: usize,
    /// An explicit supervised follow-up can only leave once its own save succeeded.
    saving: bool,
    /// Interrupt this exact turn only after this message has been saved.
    restart: Option<(usize, Option<String>)>,
    prompt: Submission,
}

/// The part of a [`Queue`] that isn't saved, as a copy of the thread needs it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Course {
    /// The number of each message.
    numbers: Vec<usize>,
    /// A window must also wait for the host to save a pending submission.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    saving: Vec<usize>,
    sending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    live_turn: Option<String>,
    paused: bool,
    held: Option<usize>,
}

impl From<VecDeque<Submission>> for Queue {
    fn from(messages: VecDeque<Submission>) -> Self {
        let mut queue = Self {
            paused: true,
            ..Self::default()
        };
        messages.into_iter().for_each(|prompt| queue.join(prompt));
        queue
    }
}

impl Serialize for Queue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.messages.iter().map(|waiting| &waiting.prompt))
    }
}

impl Queue {
    /// Takes the change id off a prompt that was already on its way when it was
    /// saved. That id never sends again, and the text waits for the person at
    /// the computer to decide.
    pub(crate) fn release(&mut self, deliveries: &[Delivery]) {
        for message in &mut self.messages {
            message
                .prompt
                .id
                .take_if(|(id, _)| deliveries.iter().any(|d| d.id == *id));
        }
    }

    /// Whether a message was written under these permissions.
    pub(super) fn holds(&self, permissions: Permissions) -> bool {
        let mut messages = self.messages.iter();
        messages.any(|message| message.prompt.permissions() == permissions)
    }

    /// Changes the permissions that every message was written under.
    pub(super) fn go_on(&mut self, change: impl Fn(&mut Permissions)) {
        for message in &mut self.messages {
            message.prompt.go_on(&change);
        }
    }

    pub(super) fn course(&self) -> Course {
        Course {
            numbers: self.messages.iter().map(|waiting| waiting.number).collect(),
            saving: self
                .messages
                .iter()
                .filter(|waiting| waiting.saving)
                .map(|waiting| waiting.number)
                .collect(),
            sending: self.sending,
            live_turn: self.live_turn.clone(),
            paused: self.paused,
            held: self.held,
        }
    }

    pub(super) fn set_course(&mut self, course: Course) {
        for (waiting, number) in self.messages.iter_mut().zip(course.numbers) {
            waiting.number = number;
            waiting.saving = course.saving.contains(&number);
        }
        self.sending = course.sending;
        self.live_turn = course.live_turn;
        self.paused = course.paused;
        self.held = course.held;
    }

    pub(crate) fn same_prompts(&self, other: &Self) -> bool {
        let mine = self.messages.iter().map(|waiting| &waiting.prompt);
        mine.eq(other.messages.iter().map(|waiting| &waiting.prompt))
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// The first prompt is on its way to the agent.
    pub fn sending(&self) -> bool {
        self.sending
    }

    pub fn live_turn(&self) -> Option<&str> {
        self.live_turn.as_deref()
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Globe stopped as the next prompt went out, so the agent may have it.
    pub fn may_have_gone(&self) -> bool {
        !self.sending
            && self
                .messages
                .front()
                .is_some_and(|next| next.prompt.leaving)
    }

    /// The number and the first words of every waiting prompt, and what it shows.
    pub fn previews(&self) -> impl Iterator<Item = (usize, &str, &[Picture])> {
        self.messages.iter().map(|Waiting { number, prompt, .. }| {
            let pictures = &*prompt.entry().1.pictures;
            (*number, prompt.preview(), pictures)
        })
    }

    /// All of the message with this number, while it waits.
    pub fn message(&self, number: usize) -> Option<&Message> {
        let place = self.place(number)?;
        Some(self.messages[place].prompt.entry().1)
    }

    /// In the same order as prompts, including a message currently being sent.
    /// Unlike the desktop row number, this ID survives a restart or reorder.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.messages
            .iter()
            .map(|entry| entry.prompt.queued_run.as_str())
    }

    /// Every waiting prompt, with the change id of a remote client's.
    pub fn prompts(&self) -> impl Iterator<Item = (Option<&str>, &Message)> {
        self.messages.iter().map(|waiting| waiting.prompt.entry())
    }

    fn join(&mut self, prompt: Submission) {
        let waiting = self.number(prompt);
        self.messages.push_back(waiting);
    }

    fn number(&mut self, mut prompt: Submission) -> Waiting {
        if prompt.queued_run.is_empty() {
            prompt.queued_run = prompt
                .entry()
                .0
                .map(Self::delivery_run)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        }
        let number = self.next;
        self.next += 1;
        Waiting {
            number,
            prompt,
            saving: false,
            restart: None,
        }
    }

    /// Where a message is that isn't on its way.
    fn place(&self, number: usize) -> Option<usize> {
        let mut messages = self.messages.iter();
        let place = messages.position(|waiting| waiting.number == number)?;
        (!self.messages[place].saving && (place > 0 || !self.sending)).then_some(place)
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
        // Only an explicit retry can send a comparison draft before the first receipt.
        if self.record.board_agent().is_some() || self.comparison_pin().is_some() {
            return Some(Refusal::Busy);
        }
        let step = self.preparing.as_ref();
        if self.record.visibility == Visibility::Archived {
            Some(Refusal::Archived)
        } else if self.stopping {
            Some(Refusal::Stopping)
        } else if self.record.queue.sending {
            Some(Refusal::Sending)
        } else if step.is_some_and(Preparation::has_prompt)
            || matches!(self.pending, Some(Command::Prompt(_)))
        {
            // Its reply is still to come. If it never goes out, the queue pauses.
            None
        } else if step.is_some() {
            Some(Refusal::Busy)
        } else if matches!(
            // The draft may be on its way to the agent as the reason for this decline.
            self.pending,
            Some(Command::Answer {
                decision: Decision::Deny { .. },
                ..
            })
        ) {
            Some(Refusal::Answering)
        } else if step.is_none() && self.waits_for_a_limit() && !self.replying() {
            // It goes out with the others. Sent now, it would only meet the same limit.
            None
        } else if !self.record.session.turn_open()
            || self.record.session.status() == Status::Interrupting
        {
            Some(Refusal::Idle)
        } else {
            None
        }
    }

    /// Adds a follow-up to the running reply.
    pub fn enqueue(
        &mut self,
        catalog: &Catalog,
        message: impl Into<Message>,
    ) -> Result<(), Refusal> {
        self.enqueue_as(catalog, message.into(), None)
    }

    pub(super) fn enqueue_as(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
    ) -> Result<(), Refusal> {
        let source = if id.is_some() {
            PromptSource::Client
        } else {
            PromptSource::Composer
        };
        let waiting = self.waiting(catalog, message, id)?;
        self.queue_waiting(waiting, false, source);
        Ok(())
    }

    pub(super) fn decline_and_queue(
        &mut self,
        catalog: &Catalog,
        answer: Command,
        reason: String,
        source: PromptSource,
    ) -> Result<(), Refusal> {
        // Validate the follow-up before answering. If the writer refuses the
        // decline, the reason must not become a separate prompt.
        let waiting = self.waiting(catalog, reason.into(), None)?;
        self.send(answer)?;
        self.queue_waiting(waiting, false, source);
        Ok(())
    }

    pub(super) fn interrupt_for_goal(
        &mut self,
        catalog: &Catalog,
        message: Message,
    ) -> Result<(), Refusal> {
        let waiting = self.waiting(catalog, message, None)?;
        self.interrupt_and_queue(waiting)
    }

    fn interrupt_and_queue(&mut self, waiting: Waiting) -> Result<(), Refusal> {
        self.send(Command::Interrupt)?;
        self.record.queue.after_interrupt = Some(waiting.number);
        self.queue_waiting(waiting, true, PromptSource::Composer);
        Ok(())
    }

    pub(super) fn resumes_after_interrupt(&mut self, outcome: &Outcome) -> bool {
        let queue = &mut self.record.queue;
        let Some(number) = queue.after_interrupt.take() else {
            return false;
        };
        let Some(first) = queue.messages.front() else {
            return false;
        };
        if queue.paused || first.number != number {
            return false;
        }
        if first.prompt.paired_acp() {
            // An ordinary end_turn can race session/cancel. Only a confirmed
            // cancellation of our prompt authorizes the paired replacement.
            return self.record.session.status() == Status::Interrupting
                && *outcome == Outcome::Interrupted;
        }
        matches!(outcome, Outcome::Interrupted | Outcome::Completed)
    }

    fn check_steer(
        &self,
        catalog: &Catalog,
        turn: Option<usize>,
        after_save: bool,
    ) -> Result<(), Refusal> {
        if self.queue().messages.iter().any(|m| m.saving) {
            return Err(Refusal::Held);
        }
        self.check_steer_target(catalog, turn, after_save)
    }

    fn check_steer_target(
        &self,
        catalog: &Catalog,
        turn: Option<usize>,
        after_save: bool,
    ) -> Result<(), Refusal> {
        let queue = self.queue();
        if !self.open()
            || !self.record.opened()
            || self.record.board_agent().is_some()
            || self.held()
            || queue.held.is_some()
        {
            return Err(Refusal::Held);
        }
        if (!after_save && (queue.sending() || self.flight.is_some()))
            || queue.steering.is_some()
            || queue.may_have_gone()
        {
            return Err(Refusal::Sending);
        }
        if self.save_error.is_some() {
            return Err(Refusal::Unsaved);
        }
        if !self.all_match(catalog) {
            return Err(Refusal::SettingsChanged);
        }
        self.check_policy(catalog).map_err(Refusal::Failed)?;
        let Some(turn) = turn else {
            if self.busy() || self.goes_on_ms().is_some() || !self.can_resume(catalog) {
                return Err(Refusal::Outdated);
            }
            return Ok(());
        };
        let session = &self.record.session;
        if self.record.turn_count() != turn
            || session.status() != Status::Working
            || !session.turns().last().is_some_and(|last| {
                matches!(
                    last.state,
                    TurnState::Running {
                        interrupt_requested: false
                    }
                )
            })
        {
            return Err(Refusal::Outdated);
        }
        if self.stopping
            || self.pending.is_some()
            || self.preparing.is_some()
            || self.error.is_some()
        {
            return Err(Refusal::Busy);
        }
        if !queue.is_empty() && queue.paused() {
            return Err(Refusal::Paused);
        }
        let agent = self.agent.as_ref().ok_or(Refusal::Idle)?;
        if self.resolve(catalog, &agent.model) != self.model(catalog)
            || agent.settings.permissions != self.record.permissions
            || agent.settings.interaction != self.record.interaction
            || agent.settings.effort != self.level(catalog)
        {
            return Err(Refusal::SettingsChanged);
        }
        Ok(())
    }

    pub(super) fn steer(
        &mut self,
        catalog: &Catalog,
        turn: usize,
        target: Option<String>,
        message: Message,
    ) -> Result<(), Refusal> {
        if self.record.draft_message() != message || self.queue().live_turn != target {
            return Err(Refusal::Outdated);
        }
        self.check_steer(catalog, Some(turn), false)?;
        let native = self.native_target(catalog, target, &message)?;
        let waiting = self.waiting(catalog, message, None)?;
        if let Some(target) = native {
            self.queue_waiting(waiting, true, PromptSource::Composer);
            self.steer_front(catalog, target);
            Ok(())
        } else {
            self.interrupt_and_queue(waiting)
        }
    }

    pub(super) fn steer_queued(
        &mut self,
        catalog: &Catalog,
        turn: Option<usize>,
        target: Option<String>,
        number: usize,
    ) -> Result<(), Refusal> {
        if self
            .queue()
            .messages
            .front()
            .is_none_or(|head| head.number != number)
            || self.queue().live_turn != target
        {
            return Err(Refusal::Outdated);
        }
        self.check_steer(catalog, turn, false)?;
        if turn.is_none() {
            return self.resume_queue(catalog);
        }
        let head = self.queue().messages[0].prompt.entry().1.clone();
        if let Some(target) = self.native_target(catalog, target, &head)? {
            self.steer_front(catalog, target);
            return Ok(());
        }
        // Keep the original submission, including its delivery ID and pictures.
        // Only the normal queue acknowledgement can remove it.
        self.send(Command::Interrupt)?;
        self.record.queue.after_interrupt = Some(number);
        Ok(())
    }

    fn queue_waiting(&mut self, waiting: Waiting, first: bool, source: PromptSource) {
        let (_, message) = waiting.prompt.entry();
        if source == PromptSource::Composer && self.record.draft == message.text {
            self.record.draft.clear();
            let sent = |picture: &Picture| message.pictures.contains(picture);
            self.record.draft_pictures.retain(|picture| !sent(picture));
        }
        if first {
            self.record.queue.messages.push_front(waiting);
        } else {
            self.record.queue.messages.push_back(waiting);
        }
        self.save();
        self.effects.push(Effect::Taken { queued: true });
    }

    pub(crate) fn check_active_queue(&self, catalog: &Catalog) -> Result<(), Refusal> {
        if self.archive.is_none() {
            return Err(Refusal::Unsaved);
        }
        self.check_steer(catalog, Some(self.record.turn_count()), false)
    }

    // Finishing a queue save doesn't change the shell summary. Keep the
    // provider advertised while another enqueue would still be refused.
    pub(crate) fn advertises_active_queue(&self, catalog: &Catalog) -> bool {
        self.archive.is_some()
            && self
                .check_steer_target(catalog, Some(self.record.turn_count()), false)
                .is_ok()
    }

    /// The host waits for this exact save. It must never start an idle turn
    /// or take text from the desktop composer.
    pub(crate) fn enqueue_supervised(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: String,
    ) -> Result<async_channel::Receiver<Result<(), String>>, Refusal> {
        if self.archive.is_none() || self.save_error.is_some() {
            return Err(Refusal::Unsaved);
        }
        let queue = self.queue();
        if queue.held.is_some() || (!queue.is_empty() && queue.paused()) {
            return Err(Refusal::Held);
        }
        if !self.all_match(catalog)
            || self.agent.as_ref().is_some_and(|agent| {
                agent.settings.interaction != self.record.interaction
                    || agent.settings.effort != self.level(catalog)
            })
        {
            return Err(Refusal::SettingsChanged);
        }
        let mut waiting = self.waiting(catalog, message, Some((id, Delivered::Queued)))?;
        waiting.saving = true;
        self.record.queue.messages.push_back(waiting);
        self.begin_save().ok_or(Refusal::Unsaved)
    }

    pub(crate) fn queue_saved(&mut self, catalog: &Catalog, id: &str, saved: Result<(), String>) {
        let success = saved.is_ok();
        self.saved(saved);
        let queue = &mut self.record.queue;
        let Some(place) = queue
            .messages
            .iter()
            .position(|waiting| waiting.saving && waiting.prompt.entry().0 == Some(id))
        else {
            return;
        };
        if success {
            queue.messages[place].saving = false;
            if let Some((turn, target)) = queue.messages[place].restart.take() {
                let number = queue.messages[place].number;
                if place == 0
                    && queue.live_turn == target
                    && self.check_steer(catalog, Some(turn), false).is_ok()
                    && self.send(Command::Interrupt).is_ok()
                {
                    self.record.queue.after_interrupt = Some(number);
                } else {
                    self.pause_queue();
                }
                self.changed();
                return;
            }
            // The active reply may have ended while the archive was writing.
            if place == 0 {
                let _ = self.go_on(catalog);
            }
        } else {
            if let Some(waiting) = queue.messages.remove(place) {
                for picture in &waiting.prompt.entry().1.pictures {
                    self.discard_on_save(picture);
                }
            }
            self.changed();
        }
    }

    fn waiting(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
    ) -> Result<Waiting, Refusal> {
        if self.retiring {
            return Err(Refusal::Held);
        }
        if let Some(refusal) = self.queue_refusal() {
            return Err(refusal);
        }
        if message.is_blank() {
            return Err(Refusal::Empty);
        }
        self.goal_command(catalog, &message)?;
        self.check_policy(catalog).map_err(Refusal::Failed)?;
        if self.record.queue.messages.is_empty() {
            self.record.queue.paused = false;
        }
        // **Try again** while a limit lasts.
        let again = !self.tries_again() && self.unanswered().as_ref() == Some(&message);
        let mut next = Submission::new(self, catalog, message);
        next.id = id;
        next.again = again;
        next.repeats = self.last_turn().filter(|_| again);
        if self.record.wake() {
            self.changed();
        }
        Ok(self.record.queue.number(next))
    }

    /// Whether every queued prompt would still go where it was written to go.
    pub fn all_match(&self, catalog: &Catalog) -> bool {
        let mut waiting = self.record.queue.messages.iter();
        waiting.all(|waiting| waiting.prompt.matches(self, catalog))
    }

    /// Everything that waits goes to what is selected now, as if it had been written just
    /// now. A time that the change of the selection took away comes back.
    pub fn use_selection(&mut self, catalog: &Catalog) -> Result<(), Refusal> {
        if self.record.queue.sending {
            return Err(Refusal::Sending);
        }
        for place in 0..self.record.queue.messages.len() {
            let message = self.record.queue.messages[place].prompt.entry().1.clone();
            let mut prompt = Submission::new(self, catalog, message);
            let old = &mut self.record.queue.messages[place].prompt;
            prompt.id = old.id.take();
            prompt.queued_run = std::mem::take(&mut old.queued_run);
            prompt.again = old.again;
            prompt.repeats = old.repeats;
            prompt.leaving = old.leaving;
            *old = prompt;
        }
        self.bring_time_back();
        self.save();
        self.changed();
        Ok(())
    }

    /// Goes on at the time that something other than the user's **Don't** took away, if
    /// that is still to come. Returns whether it does.
    pub(super) fn bring_time_back(&mut self) -> bool {
        if !self.record.queue.is_empty()
            && !self.busy()
            && let Some(at) = self.taken_time()
        {
            self.taken_time = None;
            self.record.queue.paused = true;
            self.record.goes_on_ms = Some(at);
            self.effects.push(Effect::Wait(at));
            return true;
        }
        false
    }

    /// Whether the next queued prompt would still go where it was written to go.
    pub fn next_matches(&self, catalog: &Catalog) -> bool {
        let next = self.record.queue.messages.front();
        next.is_some_and(|next| next.prompt.matches(self, catalog))
    }

    /// Whether [`Thread::resume_queue`] would do any good now.
    pub fn can_resume(&self, catalog: &Catalog) -> bool {
        self.record.visibility != Visibility::Archived
            && self.comparison_pin().is_none()
            && self.record.queue.paused
            && !self.record.queue.sending
            && !self.stopping
            && self.preparing.is_none()
            && self.next_matches(catalog)
    }

    /// Lets a paused queue go on, now or when the running reply ends.
    pub fn resume_queue(&mut self, catalog: &Catalog) -> Result<(), Refusal> {
        if !self.can_resume(catalog) {
            return Err(Refusal::Busy);
        }
        self.record.queue.paused = false;
        self.record.goes_on_ms = None;
        self.taken_time = None;
        self.clear_error();
        self.go_on(catalog)
    }

    /// When the queue goes on by itself. See [`Thread::go_on_at`].
    pub fn goes_on_ms(&self) -> Option<u64> {
        self.record.goes_on_ms
    }

    /// Whether the last prompt got no whole answer and waits in the queue again, maybe
    /// in other words.
    pub fn tries_again(&self) -> bool {
        let last = self.last_turn();
        // Somebody can have sent another one since, and met the same limit.
        let repeats = |turn: Option<u32>| last.is_none() || turn.is_none() || turn == last;
        let mut waiting = self.record.queue.messages.iter();
        waiting.any(|m| m.prompt.again && repeats(m.prompt.repeats))
    }

    /// Nothing while the transcript is only on disk.
    fn last_turn(&self) -> Option<u32> {
        let turns = self.record.session.turns().len();
        let last = turns.checked_sub(1).filter(|_| self.record.opened())?;
        u32::try_from(last).ok()
    }

    /// The limit that the user told this thread to wait for hasn't started again yet, also
    /// if they changed their mind about going on by itself.
    fn waits_for_a_limit(&self) -> bool {
        let still = |(limited, at): &(Model, u64)| {
            limited == self.choice() && *at > millis(SystemTime::now())
        };
        let still = self.limited_until.as_ref().is_some_and(still);
        (self.record.goes_on_ms.is_some() || still) && !self.record.queue.is_empty()
    }

    /// The last prompt, if its reply failed, was stopped or was cut off.
    fn unanswered(&self) -> Option<Message> {
        let turn = self.record.session.turns().last()?;
        let whole = match turn.state {
            TurnState::Finished(ref outcome) => *outcome == Outcome::Completed,
            _ => true,
        };
        (!whole).then_some(())?;
        Some(Message {
            text: turn.prompt.clone()?,
            pictures: turn.pictures.clone(),
        })
    }

    /// Has the queue go on by itself at this time, in milliseconds since 1970. With
    /// `again`, the last prompt goes first if it got no whole answer, to what is
    /// selected now. The queue is paused until then, so everything in it can still be
    /// changed. Whatever pauses it later withdraws the time.
    pub fn go_on_at(&mut self, catalog: &Catalog, at_ms: u64, again: bool) -> Result<(), Refusal> {
        if self.record.board_agent().is_some() || self.comparison_pin().is_some() {
            return Err(Refusal::SettingsChanged);
        }
        if self.record.visibility == Visibility::Archived {
            return Err(Refusal::Archived);
        }
        if self.busy() || self.retiring {
            return Err(Refusal::Busy);
        }
        if again && !self.record.opened() {
            // The last prompt is only on disk yet.
            self.open_transcript();
            self.preparing = Some(Preparation::OpeningFor(at_ms));
            self.changed();
            return Ok(());
        }
        // The user counts on all of them.
        if !self.all_match(catalog) {
            return Err(Refusal::SettingsChanged);
        }
        let last = self.unanswered().filter(|_| again && !self.tries_again());
        if let Some(last) = last {
            let mut last = Submission::new(self, catalog, last);
            last.again = true;
            last.repeats = self.last_turn();
            let last = self.record.queue.number(last);
            // An older one that never got its answer comes first.
            let messages = &mut self.record.queue.messages;
            let older = messages.iter().rposition(|m| m.prompt.again);
            messages.insert(older.map_or(0, |older| older + 1), last);
        }
        if self.record.queue.is_empty() {
            return Err(Refusal::NothingQueued);
        }
        self.record.queue.paused = true;
        self.taken_time = None;
        self.limited_until = Some((self.choice().clone(), at_ms));
        self.record.goes_on_ms = Some(at_ms);
        // The user has seen how it ended, or they would not have said this.
        self.record.unread = false;
        self.effects.push(Effect::Wait(at_ms));
        self.save();
        self.changed();
        Ok(())
    }

    /// The user said no. A time that a change took away doesn't come back either.
    pub(super) fn stay_for_good(&mut self) {
        self.taken_time = None;
        self.stay();
    }

    /// Whether it goes on by itself, or would once a change is undone.
    pub fn may_go_on(&self) -> bool {
        self.record.goes_on_ms.is_some() || self.taken_time.is_some()
    }

    /// The time that a change of the selection took away, if it is still to come and says
    /// something about the provider that is selected now.
    pub fn taken_time(&self) -> Option<u64> {
        let here = |(limited, _): &(Model, u64)| limited.provider == self.choice().provider;
        let here = self.limited_until.as_ref().is_none_or(here);
        let still = |at: &u64| here && *at > millis(SystemTime::now());
        let taken = self.taken_time.filter(still);
        taken.filter(|_| self.record.goes_on_ms.is_none())
    }

    /// The queue waits for the user again.
    pub fn stay(&mut self) {
        if self.record.goes_on_ms.take().is_some() {
            self.save();
            self.changed();
        }
    }

    pub(crate) fn has_paired_acp_queue(&self) -> bool {
        self.queue()
            .messages
            .iter()
            .any(|entry| entry.prompt.paired_acp())
    }

    /// While something else is selected than what was, the queued prompts wouldn't go out,
    /// so the time is gone until the selection is as it was.
    pub(crate) fn stay_if_changed(&mut self, catalog: &Catalog) {
        let matches = self.all_match(catalog);
        if !matches && self.has_paired_acp_queue() {
            // Restoring a shared agent must not silently resume an earlier grant.
            self.stay_for_good();
            if self.record.queue.sending
                && self
                    .record
                    .queue
                    .messages
                    .front()
                    .is_some_and(|head| head.prompt.paired_acp())
                && let Some(step) = &mut self.preparing
                && step.has_prompt()
            {
                // The archive or checkout still owns a copy of the queued prompt.
                if let Some(submission) = step.cancel() {
                    self.refuse(submission, Refusal::SettingsChanged);
                }
                self.halt_queue();
                if let Some(flight) = self.flight.take() {
                    self.forget(&flight);
                }
                self.changed();
            } else if !self.record.queue.paused {
                self.record.queue.paused = true;
                self.changed();
            }
            return;
        }
        if self.record.goes_on_ms.is_some() && !matches {
            self.taken_time = self.record.goes_on_ms;
            self.stay();
        } else if matches && !self.record.settled && self.bring_time_back() {
            // Only then: a window answers each change with an action, which leads here.
            self.save();
            self.changed();
        }
    }

    /// The time that [`Thread::go_on_at`] named may have come. One that was changed
    /// since has a wait of its own.
    pub(crate) fn time_is_up(&mut self, catalog: &Catalog, now_ms: u64) {
        // The next Globe reads the time from disk.
        if self.retiring || self.record.goes_on_ms.is_none_or(|at| at > now_ms) {
            return;
        }
        // A window holds prompts back while it shows something that could change where
        // they go. This one is for what was selected at the click, and nobody may be
        // there to close that.
        let held = std::mem::take(&mut self.held);
        // An edit of the first message that was left open doesn't hold it back either. What
        // was saved goes out, and the window keeps the new words. The queue stops at a later
        // one, as it always does.
        let queue = &mut self.record.queue;
        let first = queue.messages.front().map(|first| first.number);
        queue.held.take_if(|held| Some(*held) == first);
        let resumed = self.resume_queue(catalog);
        self.held = held;
        if resumed.is_err() {
            self.missed(match self.next_matches(catalog) {
                true => {
                    "Globe couldn’t send this when it was to continue. Press Resume to try again."
                }
                false => "The workspace or agent settings changed, so this thread didn’t continue.",
            });
        }
        self.changed();
    }

    /// A time passed, and nothing went out. The user counts on it, so it is news.
    pub(super) fn missed(&mut self, why: &str) {
        self.record.wake();
        self.record.goes_on_ms = None;
        self.record.queue.paused = true;
        self.record.unread = true;
        self.error = Some(why.into());
        self.save();
    }

    /// Sends the next prompt, unless that has to wait for the running reply.
    pub(super) fn go_on(&mut self, catalog: &Catalog) -> Result<(), Refusal> {
        if self.busy() || self.record.queue.paused {
            return Ok(());
        }
        self.advance(catalog)
    }

    pub(super) fn advance(&mut self, catalog: &Catalog) -> Result<(), Refusal> {
        let Some(next) = self.record.queue.messages.front() else {
            return Err(Refusal::NothingQueued);
        };
        // Its new words come soon, so this is no reason to pause.
        if next.saving || self.record.queue.held == Some(next.number) {
            return Err(Refusal::Held);
        }
        let next = &next.prompt;
        let refusal = if self.record.queue.paused {
            Some(Refusal::Paused)
        } else if self.record.queue.sending {
            Some(Refusal::Sending)
        } else if self.busy() {
            Some(Refusal::Busy)
        } else if self.held() {
            Some(Refusal::Held)
        } else if let Some(error) = &self.error {
            Some(Refusal::Failed(error.clone()))
        } else if let Some(error) = &self.save_error {
            Some(Refusal::Failed(error.clone()))
        } else if !next.matches(self, catalog) {
            Some(Refusal::SettingsChanged)
        } else {
            None
        };
        if let Some(refusal) = refusal {
            // Nobody may be there to see that it stopped.
            self.record.unread |= refusal == Refusal::SettingsChanged;
            self.record.goes_on_ms = None;
            self.record.queue.paused = true;
            return Err(refusal);
        }
        if let Err(why) = self.check_policy(catalog) {
            return Err(self.fail_folder(why));
        }
        let next = next.clone();
        self.record.queue.sending = true;
        if let Some(next) = self.record.queue.messages.front_mut() {
            let before = std::mem::replace(&mut next.prompt.leaving, true);
            self.record.queue.left_before = before;
        }
        let sent = self.send_prompt(catalog, next);
        if !self.busy() {
            self.pause_queue();
        }
        sent
    }

    pub(super) fn pause_queue(&mut self) {
        self.record.goes_on_ms = None;
        self.halt_queue();
    }

    /// [`Thread::pause_queue`] because Globe ends. The next one keeps the time.
    pub(super) fn halt_queue(&mut self) {
        let queue = &mut self.record.queue;
        queue.after_interrupt = None;
        queue.paused = true;
        // The agent's writer says when it has a prompt, so this one didn't go.
        if queue.steering.is_none()
            && std::mem::take(&mut queue.sending)
            && let Some(next) = queue.messages.front_mut()
        {
            next.prompt.leaving = queue.left_before;
            self.dirty = true;
        }
    }

    pub(super) fn acknowledge_queued(&mut self, message: &Message) -> bool {
        if self.record.queue.sending
            && self
                .record
                .queue
                .messages
                .front()
                .is_some_and(|waiting| waiting.prompt.is(message))
        {
            self.record.queue.messages.pop_front();
            self.record.queue.sending = false;
            self.dirty = true;
            return true;
        }
        false
    }

    /// Keeps a message back while it is being rewritten, or lets it go on. The
    /// rest of the queue doesn't pause. Whether the next one can go out now is no
    /// matter of this message, and shows in the queue.
    pub fn hold_queued(&mut self, catalog: &Catalog, held: Option<usize>) -> Result<(), Refusal> {
        if let Some(number) = held
            && self.record.queue.place(number).is_none()
        {
            return Err(Refusal::Sending);
        }
        let queue = &mut self.record.queue;
        if std::mem::replace(&mut queue.held, held) == held || queue.is_empty() {
            return Ok(());
        }
        let _ = self.go_on(catalog);
        Ok(())
    }

    /// The window that was rewriting a message is gone. Its old words must not go
    /// out by themselves, unless the user agreed to a time for that.
    pub(super) fn release_queued(&mut self) {
        if self.record.queue.held.take().is_some() && self.record.goes_on_ms.is_none() {
            self.pause_queue();
        }
    }

    /// Gives a message other words. It keeps its pictures and its place, and goes to the model,
    /// effort and permissions selected now, as if it had been written again.
    pub fn rewrite_queued(
        &mut self,
        catalog: &Catalog,
        number: usize,
        text: &str,
    ) -> Result<(), Refusal> {
        let place = self.record.queue.place(number).ok_or(Refusal::Sending)?;
        let mut message = Message::from(text);
        let (_, old) = self.record.queue.messages[place].prompt.entry();
        message.pictures.clone_from(&old.pictures);
        if message.is_blank() {
            return Err(Refusal::Empty);
        }
        self.goal_command(catalog, &message)?;
        self.record
            .queue
            .after_interrupt
            .take_if(|pending| *pending == number);
        let mut prompt = Submission::new(self, catalog, message);
        let old = &mut self.record.queue.messages[place].prompt;
        prompt.id = old.id.take();
        prompt.queued_run = std::mem::take(&mut old.queued_run);
        prompt.again = old.again;
        prompt.repeats = old.repeats;
        *old = prompt;
        self.save();
        Ok(())
    }

    /// The next message may have waited for this one.
    pub fn remove_queued(&mut self, catalog: &Catalog, number: usize) -> Result<(), Refusal> {
        let queue = &mut self.record.queue;
        let place = queue.place(number).ok_or(Refusal::Sending)?;
        let gone = queue.messages.remove(place);
        if queue.is_empty() {
            self.record.goes_on_ms = None;
            self.taken_time = None;
        }
        let queue = &mut self.record.queue;
        queue.held.take_if(|held| *held == number);
        // Keep both IDs reserved after a local cancellation and restart.
        if let Some(gone) = &gone
            && gone.prompt.supervised_queue()
            && let Some((id, asked)) = &gone.prompt.id
        {
            self.record.deliveries.push(Delivery {
                id: id.clone(),
                asked: *asked,
                turn: None,
                followup: None,
                cancelled: true,
            });
        }
        for picture in gone.iter().flat_map(|gone| &gone.prompt.entry().1.pictures) {
            self.discard_on_save(picture);
        }
        self.save();
        let _ = self.go_on(catalog);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Queue, Submission, Thread};
    use crate::{
        history::{Delivered, Delivery, Record},
        models::{Catalog, Model},
        thread::{Action, Refusal},
    };
    use globe_core::{
        runtime::Update,
        session::{Command, Event, SessionId},
    };

    #[test]
    fn steering_cannot_retarget_a_draft_or_an_edited_or_replaced_head() {
        let catalog = Catalog::loading();
        let mut thread = Thread::new(Record::new("/a/globe".into()), None, Model::default());
        thread.receive(
            &catalog,
            [
                Update::Event(Event::ProcessStarted),
                Update::Event(Event::Sent(Command::Prompt("start".into()))),
                Update::Event(Event::TurnStarted {
                    session: SessionId::new("s"),
                    model: "test".into(),
                    cwd: "/a/globe".into(),
                }),
            ],
        );
        thread.enqueue(&catalog, "first").unwrap();
        thread.enqueue(&catalog, "second").unwrap();
        thread.keep_draft("new words");
        let first = thread.queue().previews().next().unwrap().0;
        let queued = Action::SteerQueued {
            turn: Some(1),
            target: None,
            number: first,
        };
        let steer = |turn, text: &str| Action::Steer {
            turn,
            target: None,
            message: text.into(),
        };
        assert_eq!(
            thread.perform(&catalog, steer(0, "new words")),
            Err(Refusal::Outdated)
        );
        assert_eq!(
            thread.perform(&catalog, steer(1, "old words")),
            Err(Refusal::Outdated)
        );
        thread.hold_queued(&catalog, Some(first)).unwrap();
        assert_eq!(thread.perform(&catalog, queued.clone()), Err(Refusal::Held));
        thread.remove_queued(&catalog, first).unwrap();
        assert_eq!(thread.perform(&catalog, queued), Err(Refusal::Outdated));
        assert_eq!(
            thread.perform(&catalog, steer(1, "new words")),
            Err(Refusal::Idle)
        );
        assert_eq!(thread.record().draft, "new words");
        assert_eq!(
            thread
                .queue()
                .previews()
                .map(|(_, text, _)| text)
                .collect::<Vec<_>>(),
            ["second"]
        );
        assert!(!thread.stopping());
    }

    #[test]
    fn queue_entry_ids_survive_connect_and_older_records_without_changing_delivery_ids() {
        let mut thread = Thread::new(Record::new("/project".into()), None, Model::default());
        let catalog = Catalog::loading();
        let prompt = Submission::new(&thread, &catalog, "Same words".into());
        let old = serde_json::to_value(&prompt).unwrap();
        let mut connect = old.clone();
        connect["name"] = "connect-entry".into();
        connect["id"] = serde_json::json!(["delivery", "Queued"]);
        let mut orbit = old.clone();
        orbit["queued_run"] = "orbit-entry".into();
        thread.record.queue =
            serde_json::from_value(serde_json::json!([connect, old, orbit])).unwrap();
        let ids: Vec<_> = thread.queue().names().map(str::to_owned).collect();
        assert_eq!(ids[0], "connect-entry");
        assert!(uuid::Uuid::try_parse(&ids[1]).is_ok());
        assert_eq!(ids[2], "orbit-entry");
        thread.rewrite_queued(&catalog, 0, "Edited").unwrap();
        thread.use_selection(&catalog).unwrap();
        let saved = serde_json::to_vec(thread.queue()).unwrap();
        let loaded: Queue = serde_json::from_slice(&saved).unwrap();
        assert!(loaded.paused());
        assert_eq!(loaded.names().collect::<Vec<_>>(), ids);
        let entries: Vec<_> = loaded
            .names()
            .zip(loaded.prompts())
            .map(|(name, (delivery, message))| (name, delivery, message.text.as_str()))
            .collect();
        assert_eq!(
            entries,
            [
                ("connect-entry", Some("delivery"), "Edited"),
                (ids[1].as_str(), None, "Same words"),
                ("orbit-entry", None, "Same words"),
            ]
        );
    }

    #[test]
    fn changing_history_consent_cannot_retarget_a_saved_prompt() {
        let catalog = Catalog::loading();
        let mut record = Record::new("/project".into());
        record
            .session
            .import_exchange("Secret".into(), "Answer".into());
        record.sources.insert(0, crate::history::Source::default());
        let mut thread = Thread::new(record, None, Model::default());
        let message = Submission::new(&thread, &catalog, "Follow up".into());
        let mut queue = Queue::default();
        queue.join(message);
        thread.record.queue = serde_json::from_slice(&serde_json::to_vec(&queue).unwrap()).unwrap();
        assert!(thread.can_resume(&catalog));
        thread.set_history(0, true).unwrap();
        assert!(thread.queue().paused());
        assert!(!thread.can_resume(&catalog));
        assert_eq!(thread.resume_queue(&catalog), Err(Refusal::Busy));
        thread.use_selection(&catalog).unwrap();
        assert!(thread.can_resume(&catalog));
        thread.set_history(0, false).unwrap();
        assert!(!thread.can_resume(&catalog));
        assert_eq!(thread.queue().prompts().next().unwrap().1.text, "Follow up");
    }

    #[test]
    fn a_remote_queue_entry_cannot_consume_an_identical_desktop_draft() {
        let catalog = Catalog::loading();
        let mut thread = Thread::new(Record::new("/project".into()), None, Model::default());
        thread.receive(
            &catalog,
            [
                Update::Event(Event::ProcessStarted),
                Update::Event(Event::Sent(Command::Prompt("Start".into()))),
                Update::Event(Event::TurnStarted {
                    session: SessionId::new("s"),
                    model: "test".into(),
                    cwd: "/project".into(),
                }),
            ],
        );
        thread.keep_draft("Same words");
        thread
            .enqueue_as(
                &catalog,
                "Same words".into(),
                Some(("remote".into(), Delivered::Queued)),
            )
            .unwrap();
        assert_eq!(thread.record().draft, "Same words");
        // A remote decline carries no change ID on its queued explanation.
        let reason = thread.waiting(&catalog, "Same words".into(), None).unwrap();
        thread.queue_waiting(reason, false, super::PromptSource::Client);
        assert_eq!(thread.record().draft, "Same words");
        thread.enqueue(&catalog, "Same words").unwrap();
        assert!(thread.record().draft.is_empty());
        assert_eq!(thread.queue().len(), 3);
        let ids: std::collections::HashSet<_> = thread.queue().names().collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn an_id_that_was_on_its_way_never_sends_again_after_a_restart() {
        let record = Record::new("/a/globe".into());
        let thread = Thread::new(record, None, Model::default());
        let mut queue = Queue::default();
        for id in ["went", "waits"] {
            let mut next = Submission::new(&thread, &Catalog::loading(), format!("It {id}").into());
            next.id = Some((id.into(), Delivered::Queued));
            queue.join(next);
        }
        let saved = serde_json::to_string(&queue).unwrap();
        let mut loaded: Queue = serde_json::from_str(&saved).unwrap();
        loaded.release(&[Delivery {
            id: "went".into(),
            turn: None,
            followup: None,
            cancelled: false,
            asked: Delivered::Queued,
        }]);
        assert!(loaded.paused());
        let prompts = loaded.prompts().map(|(id, message)| (id, &*message.text));
        let prompts: Vec<_> = prompts.collect();
        assert_eq!(prompts, [(None, "It went"), (Some("waits"), "It waits")]);
    }
}
