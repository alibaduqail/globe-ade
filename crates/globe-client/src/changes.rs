//! What this side changes on the computer. Each change has an id. When a
//! connection ends before the reply, the next one asks what became of it. A
//! prompt is never repeated here: only the user sends one again, and then under
//! the same id, which the computer runs once.

use crate::{
    client::{Asked, Client, Told},
    limits::BUSY_ANSWERS,
};
use globe_protocol::{
    Answer, Body, Error, ErrorCode, MessageId, Op, Response, Status, ThreadId, TurnHeader,
    limits::PROMPT_BYTES,
};

/// What became of a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The agent has the prompt.
    Started,
    /// The prompt waits behind the running turn. [`Outcome::Ran`] or
    /// [`Outcome::Forgotten`] follows once more is known.
    Queued,
    ThreadStarted(ThreadId),
    /// The prompt has a turn, or has left the queue.
    Ran,
    /// The computer did nothing. A new try is a new change.
    Refused(Error),
    /// There was no connection, so nothing went out.
    NotSent,
    /// Nobody can tell. Send it again only under the same id.
    Unknown,
    /// The computer restarted before the prompt had its turn. It did not run.
    Forgotten,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// The reply to it is on its way.
    Sent,
    /// To be asked about, this many more times.
    Open {
        left: u32,
    },
    /// The answer about it is on its way.
    Asking {
        left: u32,
    },
    /// It waits in the thread's queue. `shown` says that a status which lacks
    /// it is newer than that.
    Queued {
        shown: bool,
    },
    Unknown,
}

pub(crate) struct Change {
    state: State,
    /// The thread of a prompt.
    thread: Option<ThreadId>,
    prompt: bool,
    /// Sent more than once, or by an earlier start of this Globe.
    again: bool,
    /// Sent again after a lost connection, because it does no harm.
    harmless: Option<Op>,
}

fn over_limit(op: &Op) -> bool {
    let text = match op {
        Op::SendPrompt { text, .. } | Op::StartThread { text, .. } => text,
        Op::Answer {
            answer: Answer::Deny { message: Some(m) },
            ..
        } => m,
        _ => return false,
    };
    text.len() > PROMPT_BYTES
}

impl Client {
    /// Sends a change once. The result comes as [`Told::Result`]. An `id` that
    /// was used before stands for the same change.
    pub fn change(&mut self, id: MessageId, op: Op) {
        let refused = |outcome| Told::Result {
            id: id.clone(),
            outcome,
        };
        if !self.connected() {
            // One that may have gone out before stays open.
            let outcome = match self.changes.contains_key(&id) {
                true => Outcome::Unknown,
                false => Outcome::NotSent,
            };
            return self.tell(refused(outcome));
        }
        let too_large = refused(Outcome::Refused(ErrorCode::TooLarge.into()));
        if over_limit(&op) {
            return self.tell(too_large);
        }
        let change = Change {
            state: State::Sent,
            thread: match &op {
                Op::SendPrompt { thread, .. } => Some(thread.clone()),
                _ => None,
            },
            prompt: matches!(op, Op::SendPrompt { .. } | Op::StartThread { .. }),
            again: self.changes.contains_key(&id),
            harmless: matches!(op, Op::MarkRead { .. }).then(|| op.clone()),
        };
        if self.send(&id, op) {
            self.changes.insert(id, change);
        } else {
            self.tell(too_large);
        }
    }

    /// Takes up a prompt of an earlier start, to find out what became of it.
    /// `thread` is absent for the first prompt of a new one.
    pub fn remember(&mut self, id: MessageId, thread: Option<ThreadId>, queued: bool) {
        let state = match queued {
            true => State::Queued { shown: false },
            false => State::Open { left: BUSY_ANSWERS },
        };
        let change = Change {
            state,
            thread,
            prompt: true,
            again: true,
            harmless: None,
        };
        self.changes.insert(id, change);
        if self.connected() {
            self.ask_outcomes(true);
        }
    }

    /// The user gave up on a change whose result is not known.
    pub fn give_up(&mut self, id: &MessageId) {
        self.changes.remove(id);
    }

    pub(crate) fn changes_lost(&mut self) {
        for change in self.changes.values_mut() {
            match &mut change.state {
                state @ (State::Sent | State::Asking { .. }) => {
                    *state = State::Open { left: BUSY_ANSWERS };
                }
                State::Queued { shown } => *shown = false,
                State::Open { .. } | State::Unknown => {}
            }
        }
    }

    /// Asks about every change that is open. `all` also asks about those that
    /// had an answer, as after a new sign-in.
    pub(crate) fn ask_outcomes(&mut self, all: bool) {
        let open: Vec<MessageId> = self
            .changes
            .iter()
            .filter(|(_, change)| match change.state {
                State::Open { .. } => true,
                State::Queued { .. } | State::Unknown => all,
                State::Sent | State::Asking { .. } => false,
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in open {
            let Some(change) = self.changes.get_mut(&id) else {
                continue;
            };
            if let Some(op) = change.harmless.clone() {
                change.state = State::Sent;
                self.send(&id, op);
                continue;
            }
            if let State::Open { left } = change.state {
                change.state = State::Asking { left };
            }
            self.ask(Op::Outcome { of: id.clone() }, Asked::Outcome(id));
        }
    }

    /// The reply to a change itself.
    pub(crate) fn answered(&mut self, id: &MessageId, body: Body) {
        if let Some(change) = self.changes.get(id)
            && change.state == State::Sent
        {
            // The computer says this while it reads its threads, before it
            // knows whether it has this id.
            let left = if change.again { BUSY_ANSWERS } else { 0 };
            self.settle(id, body, left);
        }
    }

    /// The reply to a question about a change.
    pub(crate) fn outcome(&mut self, id: &MessageId, body: Body) {
        let Some(change) = self.changes.get(id) else {
            return;
        };
        let left = match change.state {
            // Sent again since. That reply decides.
            State::Sent => return,
            State::Asking { left } | State::Open { left } => left.saturating_sub(1),
            State::Queued { .. } | State::Unknown => BUSY_ANSWERS,
        };
        match body {
            Body::Result(Response::Outcome { body }) => self.settle(id, *body, left),
            // No record of it.
            Body::Error(error) if error.code == ErrorCode::OutcomeUnknown => {
                match matches!(change.state, State::Queued { .. }) {
                    // It was only in memory there.
                    true => self.unknown(id, Outcome::Forgotten),
                    false => self.unknown(id, Outcome::Unknown),
                }
            }
            Body::Error(error) if error.code == ErrorCode::Busy => {
                self.settle(id, Body::Error(error), left);
            }
            _ => self.unknown(id, Outcome::Unknown),
        }
    }

    /// Takes the first result. `left` is how often a busy computer is asked
    /// again.
    fn settle(&mut self, id: &MessageId, body: Body, left: u32) {
        let outcome = match body {
            Body::Result(Response::Done) => Outcome::Done,
            Body::Result(Response::Started) => Outcome::Started,
            Body::Result(Response::ThreadStarted { thread }) => Outcome::ThreadStarted(thread),
            Body::Result(Response::Queued) => return self.queued(id),
            Body::Error(error) if error.code == ErrorCode::Busy && left > 0 => {
                if let Some(change) = self.changes.get_mut(id)
                    && !matches!(change.state, State::Queued { .. })
                {
                    change.state = State::Open { left };
                }
                return;
            }
            Body::Error(error) if error.code != ErrorCode::OutcomeUnknown => {
                Outcome::Refused(error)
            }
            _ => return self.unknown(id, Outcome::Unknown),
        };
        self.finish(id, outcome);
    }

    fn finish(&mut self, id: &MessageId, outcome: Outcome) {
        if self.changes.remove(id).is_some() {
            let id = id.clone();
            self.tell(Told::Result { id, outcome });
        }
    }

    fn queued(&mut self, id: &MessageId) {
        let Some(change) = self.changes.get_mut(id) else {
            return;
        };
        let known = matches!(change.state, State::Queued { .. });
        // What comes after an answer to a question is newer than the answer.
        let shown = change.state != State::Sent;
        change.state = State::Queued { shown };
        if !known {
            let id = id.clone();
            let outcome = Outcome::Queued;
            self.tell(Told::Result { id, outcome });
        }
    }

    /// A prompt is kept, because a turn may still show it.
    fn unknown(&mut self, id: &MessageId, outcome: Outcome) {
        let Some(change) = self.changes.get_mut(id) else {
            return;
        };
        if !change.prompt {
            return self.finish(id, outcome);
        }
        if change.state != State::Unknown {
            change.state = State::Unknown;
            let id = id.clone();
            self.tell(Told::Result { id, outcome });
        }
    }

    /// A turn that names a prompt proves that the agent got it.
    pub(crate) fn seen<'a>(&mut self, turns: impl Iterator<Item = &'a TurnHeader>) {
        for id in turns.filter_map(|turn| turn.prompt_id.as_ref()) {
            if self.changes.get(id).is_some_and(|c| c.state != State::Sent) {
                self.finish(id, Outcome::Ran);
            }
        }
    }

    /// A prompt that was in the queue and no longer is has run, or somebody at
    /// the computer took it out.
    pub(crate) fn seen_queue(&mut self, thread: &ThreadId, status: &Status) {
        let mut gone = Vec::new();
        for (id, change) in &mut self.changes {
            let State::Queued { shown } = &mut change.state else {
                continue;
            };
            if change.thread.as_ref() != Some(thread) {
                continue;
            }
            let waits = |queued: &globe_protocol::Queued| queued.id.as_ref() == Some(id);
            if status.queue.prompts.iter().any(waits) {
                *shown = true;
            } else if *shown {
                gone.push(id.clone());
            }
        }
        for id in gone {
            self.finish(&id, Outcome::Ran);
        }
    }
}
