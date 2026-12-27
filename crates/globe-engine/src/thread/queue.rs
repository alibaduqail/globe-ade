//! Prompts written during a reply. They go out one at a time, while each reply ends well.

use super::{
    Effect, Message, Refusal, State, Thread, checkout::Preparation, submission::Submission,
};
use crate::{
    history::{Delivered, Delivery, millis},
    models::{Catalog, Model},
};
use globe_core::{
    runtime::Permissions,
    session::{Command, Decision, Outcome, Picture, Status, TurnState},
};
use serde::{Deserialize, Serialize, Serializer};
use std::collections::VecDeque;
use std::time::SystemTime;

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
    /// The message being rewritten. The ones before it still go out, and it
    /// waits for the new words.
    held: Option<usize>,
}

#[derive(Clone, Debug)]
struct Waiting {
    /// Stays the same wherever the message moves in the queue.
    number: usize,
    prompt: Submission,
}

/// The part of a [`Queue`] that isn't saved, as a copy of the thread needs it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Course {
    /// The number of each message.
    numbers: Vec<usize>,
    sending: bool,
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
            sending: self.sending,
            paused: self.paused,
            held: self.held,
        }
    }

    pub(super) fn set_course(&mut self, course: Course) {
        for (waiting, number) in self.messages.iter_mut().zip(course.numbers) {
            waiting.number = number;
        }
        self.sending = course.sending;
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
        self.messages.iter().map(|Waiting { number, prompt }| {
            let pictures = &*prompt.entry().1.pictures;
            (*number, prompt.preview(), pictures)
        })
    }

    /// All of the message with this number, while it waits.
    pub fn message(&self, number: usize) -> Option<&Message> {
        Some(self.waiting(number)?.entry().1)
    }

    pub(super) fn waiting(&self, number: usize) -> Option<&Submission> {
        let place = self.place(number)?;
        Some(&self.messages[place].prompt)
    }

    /// What each waiting prompt is called, in order. Other computers use this
    /// name, because the number is another one after a restart.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.messages
            .iter()
            .map(|waiting| waiting.prompt.name.as_str())
    }

    /// The number of the prompt with this name.
    pub(crate) fn number(&self, name: &str) -> Option<usize> {
        let mut messages = self.messages.iter();
        let found = messages.find(|waiting| waiting.prompt.name == name)?;
        Some(found.number)
    }

    /// Every waiting prompt, with the change id of a remote client's.
    pub fn prompts(&self) -> impl Iterator<Item = (Option<&str>, &Message)> {
        self.messages.iter().map(|waiting| waiting.prompt.entry())
    }

    fn join(&mut self, prompt: Submission) {
        let waiting = self.new_waiting(prompt);
        self.messages.push_back(waiting);
    }

    fn new_waiting(&mut self, prompt: Submission) -> Waiting {
        let number = self.next;
        self.next += 1;
        Waiting { number, prompt }
    }

    /// Where a message is that isn't on its way.
    fn place(&self, number: usize) -> Option<usize> {
        let mut messages = self.messages.iter();
        let place = messages.position(|waiting| waiting.number == number)?;
        (place > 0 || !self.sending).then_some(place)
    }
}

impl Thread {
    pub fn queue(&self) -> &Queue {
        &self.record.queue
    }

    pub fn can_queue(&self) -> bool {
        self.queue_refusal().is_none()
    }

    pub(super) fn queue_refusal(&self) -> Option<Refusal> {
        let step = self.preparing.as_ref();
        if self.stopping {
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
        } else if !self.takes_follow_up() {
            Some(Refusal::Idle)
        } else {
            None
        }
    }

    fn takes_follow_up(&self) -> bool {
        match &self.far {
            Some(far) => matches!(far.state, State::Running | State::Waiting),
            None => {
                self.record.session.turn_open()
                    && self.record.session.status() != Status::Interrupting
            }
        }
    }

    /// Shows the queue of a thread on another computer: each message, and its
    /// name if that computer gives them names.
    pub(super) fn show_queue(
        &mut self,
        catalog: &Catalog,
        paused: bool,
        messages: Vec<(Option<String>, Message)>,
    ) {
        let mut queue = Queue {
            next: self.record.queue.next,
            paused,
            ..Queue::default()
        };
        for (name, message) in messages {
            let mut prompt = Submission::new(self, catalog, message);
            prompt.name = name.unwrap_or(prompt.name);
            // A button that was drawn beside this message still acts on it.
            if let Some(number) = self.record.queue.number(&prompt.name) {
                queue.messages.push_back(Waiting { number, prompt });
            } else {
                queue.join(prompt);
            }
        }
        self.record.queue = queue;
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
        if self.retiring {
            return Err(Refusal::Held);
        }
        if let Some(refusal) = self.queue_refusal() {
            return Err(refusal);
        }
        if message.is_blank() {
            return Err(Refusal::Empty);
        }
        if self.record.queue.messages.is_empty() {
            self.record.queue.paused = false;
        }
        // The same save takes the message out of the draft.
        if self.record.draft == message.text {
            self.record.draft.clear();
            let sent = |picture: &Picture| message.pictures.contains(picture);
            self.record.draft_pictures.retain(|picture| !sent(picture));
        }
        // **Try again** while a limit lasts.
        let again = !self.tries_again() && self.unanswered().as_ref() == Some(&message);
        let mut next = Submission::new(self, catalog, message);
        next.id = id;
        next.again = again;
        next.repeats = self.last_turn().filter(|_| again);
        self.record.queue.join(next);
        self.save();
        self.effects.push(Effect::Taken { queued: true });
        Ok(())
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
        self.record.queue.paused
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
            let last = self.record.queue.new_waiting(last);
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

    /// While something else is selected than what was, the queued prompts wouldn't go out,
    /// so the time is gone until the selection is as it was.
    pub(crate) fn stay_if_changed(&mut self, catalog: &Catalog) {
        let matches = self.all_match(catalog);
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
                true => "Globe couldn’t send this when it was to continue. Press Resume to try again.",
                false => "This didn’t continue, because the model, effort, permissions or your own setup changed since.",
            });
        }
        self.changed();
    }

    /// A time passed, and nothing went out. The user counts on it, so it is news.
    pub(super) fn missed(&mut self, why: &str) {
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
        if self.record.queue.held == Some(next.number) {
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
        queue.paused = true;
        // The agent's writer says when it has a prompt, so this one didn't go.
        if std::mem::take(&mut queue.sending)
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

    /// Gives a message other words. It keeps its pictures, name and place, and goes to the model,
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
        let mut prompt = Submission::new(self, catalog, message);
        let old = &mut self.record.queue.messages[place].prompt;
        prompt.id = old.id.take();
        prompt.name = std::mem::take(&mut old.name);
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
        self.save();
        for picture in gone.iter().flat_map(|gone| &gone.prompt.entry().1.pictures) {
            self.discard(picture);
        }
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
    };

    #[test]
    fn a_repeated_remote_queue_does_not_use_up_message_numbers() {
        let record = Record::new("/a/globe".into());
        let mut thread = Thread::new(record, None, Model::default());
        let catalog = Catalog::loading();
        let first = || (Some("first".into()), "One.".into());
        thread.show_queue(&catalog, false, vec![first()]);
        thread.show_queue(&catalog, false, vec![first()]);
        thread.show_queue(
            &catalog,
            false,
            vec![(Some("second".into()), "Two.".into())],
        );
        let entries: Vec<_> = thread
            .queue()
            .previews()
            .map(|(number, text, _)| (number, text))
            .collect();
        assert_eq!(entries, [(1, "Two.")]);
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
            asked: Delivered::Queued,
        }]);
        assert!(loaded.paused());
        let prompts = loaded.prompts().map(|(id, message)| (id, &*message.text));
        let prompts: Vec<_> = prompts.collect();
        assert_eq!(prompts, [(None, "It went"), (Some("waits"), "It waits")]);
    }
}
