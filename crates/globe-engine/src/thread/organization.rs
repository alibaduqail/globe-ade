use super::{Outcome, Thread, TurnState};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Disposition {
    Settle,
    Archive,
}

impl Thread {
    pub(crate) fn mark_unread(&mut self) {
        if !self.record.unread {
            self.record.unread = true;
            self.save();
            self.changed();
        }
    }

    // The running turn owns this request. Never replay it after process loss,
    // restart, a different turn, or when doing so would hide pending work.
    pub(crate) fn organize_after_turn(
        &mut self,
        action: Disposition,
        enabled: bool,
    ) -> Result<(), &'static str> {
        if !enabled {
            self.on_finish.take_if(|(_, old)| *old == action);
            return Ok(());
        }
        if !self.record.session.turn_open() || !self.open() || self.stopping || self.held() {
            return Err("This turn is no longer active.");
        }
        if !self.record.queue.is_empty() || self.record.has_draft() {
            return Err("Leave this thread open while it has a draft or queued messages.");
        }
        self.on_finish = Some((self.record.turn_count(), action));
        Ok(())
    }

    pub(super) fn finish_organization(&mut self, completed: bool) {
        let Some((turn, action)) = self.on_finish.take() else {
            return;
        };
        if !completed
            || turn != self.record.turn_count()
            || !self.can_archive()
            || self.held()
            || self.record.has_draft()
            || self.error.is_some()
            || self.settled()
            || !matches!(
                self.record.session.turns().last().map(|t| &t.state),
                Some(TurnState::Finished(Outcome::Completed))
            )
        {
            return;
        }
        match action {
            Disposition::Settle => {
                let _ = self.toggle_settled();
            }
            Disposition::Archive => {
                let _ = self.archive_thread();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        history::{Record, Visibility},
        models::{Catalog, Model},
    };
    use globe_core::{
        runtime::Update,
        session::{Command, Event, SessionId},
    };

    fn running() -> Thread {
        let mut thread = Thread::new(Record::new("/example".into()), None, Model::default());
        thread.receive(
            &Catalog::loading(),
            [
                Update::Event(Event::ProcessStarted),
                Update::Event(Event::Sent(Command::Prompt("Go".into()))),
                Update::Event(Event::TurnStarted {
                    session: SessionId::new("example"),
                    model: "test".into(),
                    cwd: "/example".into(),
                }),
            ],
        );
        thread
    }
    fn finish(thread: &mut Thread, outcome: Outcome) {
        thread.receive(
            &Catalog::loading(),
            [Update::Event(Event::TurnFinished { outcome })],
        );
        assert!(thread.on_finish.is_none());
    }

    #[test]
    fn only_the_turn_that_requested_archival_can_finish_it() {
        for outcome in [
            Outcome::Completed,
            Outcome::Interrupted,
            Outcome::Failed {
                errors: vec!["offline".into()],
            },
        ] {
            let mut thread = running();
            thread
                .organize_after_turn(Disposition::Archive, true)
                .unwrap();
            assert!(thread.open());
            let success = outcome == Outcome::Completed;
            finish(&mut thread, outcome);
            assert_eq!(thread.record().visibility == Visibility::Archived, success);
        }
    }

    #[test]
    fn a_draft_queued_message_or_explicit_cancellation_keeps_the_conversation_visible() {
        for reason in ["draft", "queue", "cancel", "success"] {
            let mut thread = running();
            thread
                .organize_after_turn(Disposition::Settle, true)
                .unwrap();
            match reason {
                "draft" => {
                    thread.keep_draft("more");
                }
                "queue" => {
                    thread.enqueue(&Catalog::loading(), "follow up").unwrap();
                    thread.record.queue.paused = true;
                    assert!(!thread.queue().is_empty());
                }
                "cancel" => thread
                    .organize_after_turn(Disposition::Settle, false)
                    .unwrap(),
                _ => {}
            }
            finish(&mut thread, Outcome::Completed);
            assert_eq!(thread.settled(), reason == "success", "{reason}");
        }
    }
}
