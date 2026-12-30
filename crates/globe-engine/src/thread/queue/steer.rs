//! A steer changes the current turn. Saving, sending, and receiving the
//! provider's acknowledgement can each race its end.
use super::{Catalog, Command, Delivered, Message, Refusal, Submission, Thread};
use crate::{accounts::Provider, thread::checkout::Purpose};
use globe_core::runtime::{Order, PI_RPC_ARGS};

impl Thread {
    pub(super) fn native_target(
        &mut self,
        catalog: &Catalog,
        target: Option<String>,
        message: &Message,
    ) -> Result<Option<String>, Refusal> {
        // Native goal commands have their own lifecycle and must start a turn.
        if self.goal_command(catalog, message)?.is_some() {
            return Ok(None);
        }
        let model = self.model(catalog);
        if target.is_none()
            && (model.provider == Provider::Codex
                || catalog
                    .command_for(&model)
                    .is_some_and(|agent| agent.arguments() == PI_RPC_ARGS))
        {
            return Err(Refusal::Outdated);
        }
        Ok(target)
    }

    pub(crate) fn restart_supervised(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: String,
        turn: usize,
    ) -> Result<async_channel::Receiver<Result<(), String>>, Refusal> {
        if self.archive.is_none() {
            return Err(Refusal::Unsaved);
        }
        let count = turn.checked_add(1).ok_or(Refusal::Outdated)?;
        self.check_steer(catalog, Some(count), false)?;
        let mut waiting = self.waiting(catalog, message, Some((id, Delivered::Queued)))?;
        waiting.saving = true;
        waiting.restart = Some((count, self.queue().live_turn.clone()));
        self.record.queue.messages.push_front(waiting);
        self.begin_save().ok_or(Refusal::Unsaved)
    }

    pub(crate) fn steer_supervised(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: String,
        turn: &str,
    ) -> Result<(), Refusal> {
        if self.archive.is_none() {
            return Err(Refusal::Unsaved);
        }
        if self.queue().live_turn() != Some(turn) || turn.is_empty() {
            return Err(Refusal::Outdated);
        }
        self.check_steer(catalog, Some(self.record.turn_count()), false)?;
        if message.is_blank() {
            return Err(Refusal::Empty);
        }
        if self.goal_command(catalog, &message)?.is_some() {
            return Err(Refusal::Failed("Send a goal command as a new turn.".into()));
        }
        let mut submission = Submission::new(self, catalog, message);
        submission.steer_to = Some(turn.to_owned());
        submission.direct = true;
        self.record_delivery(id, Delivered::Prompt, Purpose::Prompt(Box::new(submission)))
    }

    pub(super) fn steer_front(&mut self, catalog: &Catalog, target: String) {
        let queue = &mut self.record.queue;
        let head = &mut queue.messages[0].prompt;
        queue.left_before = std::mem::replace(&mut head.leaving, true);
        queue.sending = true;
        let mut submission = head.clone();
        submission.steer_to = Some(target.clone());
        if let Some((id, asked)) = submission.id.take() {
            let _ = self.record_delivery(id, asked, Purpose::Prompt(Box::new(submission)));
        } else if self.archive.is_some() {
            let _ = self.record_first(Purpose::Prompt(Box::new(submission)));
        } else {
            self.send_steer(catalog, &submission, &target);
        }
    }

    pub(in crate::thread) fn send_steer(
        &mut self,
        catalog: &Catalog,
        submission: &Submission,
        target: &str,
    ) {
        let message = submission.entry().1;
        let queue = self.queue();
        if queue.live_turn() != Some(target)
            || (submission.direct && !self.direct_supervised(catalog))
            || !submission.matches(self, catalog)
            || (!submission.direct
                && (!queue.sending()
                    || queue
                        .messages
                        .front()
                        .is_none_or(|waiting| !waiting.prompt.is(message))))
            || self
                .check_steer(catalog, Some(self.record.turn_count()), true)
                .is_err()
        {
            self.fail_folder(
                "The reply or its settings changed before this message could be sent.".into(),
            );
            return;
        }
        // A tool request can arrive before the receipt. Leave pending free
        // for its answer, and track the steer independently.
        let order = Order {
            command: Command::Steer {
                turn: target.to_owned(),
                text: message.text.clone(),
            },
            pictures: message.pictures.clone(),
            folder: self.pictures_folder().unwrap_or_default(),
            preamble: None,
            suggestions: None,
        };
        let Some(runtime) = self.agent.as_ref().and_then(|agent| agent.runtime.as_ref()) else {
            self.fail_folder("The agent stopped before this message could be sent.".into());
            return;
        };
        if let Err(error) = runtime.send(order) {
            self.fail_folder(error);
            return;
        }
        self.record.queue.steering = Some((target.to_owned(), message.clone()));
        if let Some(flight) = &mut self.flight {
            flight.handed = true;
        }
        self.changed();
    }

    pub(in crate::thread) fn accepted_steer(&mut self, turn: &str, text: &str) -> bool {
        let message = self.prompt(text);
        if self.queue().live_turn() != Some(turn)
            || self
                .queue()
                .steering
                .as_ref()
                .is_none_or(|(target, sent)| target != turn || sent != &message)
        {
            return false;
        }
        if self.queue().sending() && !self.acknowledge_queued(&message) {
            return false;
        }
        self.record.queue.steering = None;
        true
    }

    pub(in crate::thread) fn rejected_steer(
        &mut self,
        turn: &str,
        reason: String,
        uncertain: bool,
    ) -> bool {
        let queue = &mut self.record.queue;
        if queue
            .steering
            .take_if(|(target, _)| target == turn)
            .is_none()
        {
            return false;
        }
        if uncertain && queue.sending {
            queue.left_before = true;
            if let Some(head) = queue.messages.front_mut() {
                head.prompt.id = None;
            }
        }
        self.pause_queue();
        if let Some(flight) = self.flight.take() {
            let why = if uncertain {
                Refusal::Unknown
            } else {
                self.forget(&flight);
                Refusal::Failed(reason.clone())
            };
            self.delivered = Some((flight.id, Err(why)));
        }
        self.error = Some(reason);
        self.changed();
        true
    }

    pub(in crate::thread) fn end_steering(&mut self) {
        self.record.queue.live_turn = None;
        if let Some((turn, _)) = &self.queue().steering {
            self.rejected_steer(
                &turn.clone(),
                "The agent stopped without confirming the follow-up.".into(),
                true,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{history::Record, models::Model};
    use globe_core::{
        runtime::Update,
        session::{Event, Outcome, SessionId},
    };

    fn awaiting_receipt() -> (Catalog, Thread) {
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
                Update::SteerReady("current".into()),
            ],
        );
        thread.enqueue(&catalog, "steer").expect("queue first");
        thread.enqueue(&catalog, "later").expect("queue second");
        thread.keep_draft("steer");
        let queue = &mut thread.record.queue;
        queue.steering = Some(("current".into(), "steer".into()));
        queue.sending = true;
        queue.messages[0].prompt.leaving = true;
        (catalog, thread)
    }

    #[test]
    fn only_a_matching_receipt_consumes_the_head_even_when_stop_races_it() {
        let (catalog, mut thread) = awaiting_receipt();
        let sent = |turn: &str, text: &str| {
            Update::Event(Event::Sent(Command::Steer {
                turn: turn.into(),
                text: text.into(),
            }))
        };
        thread.receive(
            &catalog,
            [
                sent("old", "steer"),
                sent("current", "different"),
                Update::SteerRejected {
                    turn: "old".into(),
                    reason: "stale".into(),
                    uncertain: false,
                },
            ],
        );
        assert!(thread.queue().sending());
        assert_eq!(thread.queue().len(), 2);
        assert!(thread.record.session.turns()[0].followups.is_empty());
        thread.pause_queue();
        thread.receive(
            &catalog,
            [
                sent("current", "steer"),
                sent("current", "steer"),
                Update::Event(Event::TurnFinished {
                    outcome: Outcome::Interrupted,
                }),
            ],
        );
        assert_eq!(thread.record.session.turns()[0].followups.len(), 1);
        assert_eq!(thread.record.draft, "steer");
        assert_eq!(thread.queue().len(), 1);
        assert_eq!(thread.queue().messages[0].prompt.preview(), "later");
        assert!(thread.queue().paused());
        assert!(thread.queue().live_turn().is_none());
    }

    #[test]
    fn lost_and_declined_receipts_both_pause_but_only_lost_warns_against_resending() {
        for uncertain in [true, false] {
            let (catalog, mut thread) = awaiting_receipt();
            if !uncertain {
                thread.receive(
                    &catalog,
                    [Update::SteerRejected {
                        turn: "current".into(),
                        reason: "declined".into(),
                        uncertain: false,
                    }],
                );
            }
            thread.receive(
                &catalog,
                [Update::Event(Event::TurnFinished {
                    outcome: Outcome::Completed,
                })],
            );
            assert!(thread.queue().paused());
            assert!(!thread.queue().sending());
            assert_eq!(thread.queue().len(), 2);
            assert_eq!(thread.queue().may_have_gone(), uncertain);
            assert!(thread.record.session.turns()[0].followups.is_empty());
            let saved = serde_json::to_vec(thread.queue()).expect("save queue");
            let loaded: super::super::Queue =
                serde_json::from_slice(&saved).expect("restore queue");
            assert_eq!(loaded.may_have_gone(), uncertain);
            assert!(loaded.live_turn().is_none());
        }
    }
}
