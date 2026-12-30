use super::{Catalog, Message, Queue, Refusal, Thread};
use crate::thread::Action;
use uuid::Uuid;

pub enum QueueChange {
    Edit(String),
    Cancel,
    MoveBefore(Option<usize>),
    Start,
    Steer(String),
}

impl Queue {
    pub(crate) fn delivery_run(delivery: &str) -> String {
        Uuid::new_v5(&Uuid::NAMESPACE_OID, delivery.as_bytes()).to_string()
    }

    /// Snapshot IDs must outlive the window-local numbers used by queue rows.
    pub fn pending_entries(&self) -> impl Iterator<Item = (usize, &str, Option<&str>, &Message)> {
        self.messages
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                if entry.saving || index == 0 && (self.sending || self.may_have_gone()) {
                    return None;
                }
                let (delivery, message) = entry.prompt.entry();
                Some((
                    entry.number,
                    entry.prompt.queued_run.as_str(),
                    delivery,
                    message,
                ))
            })
    }
}

impl Thread {
    pub fn check_queue_change(&self, catalog: &Catalog) -> Result<(), Refusal> {
        let queue = self.queue();
        if !self.open()
            || !self.record.opened()
            || self.record.board_agent().is_some()
            || self.held()
            || queue.held.is_some()
            || self.rewinding
        {
            return Err(Refusal::Held);
        }
        if self.stopping
            || queue.sending
            || queue.steering.is_some()
            || queue.after_interrupt.is_some()
            || queue.may_have_gone()
            || queue
                .messages
                .iter()
                .any(|m| m.saving || m.restart.is_some())
        {
            return Err(Refusal::Sending);
        }
        if self.save_error.is_some() {
            return Err(Refusal::Unsaved);
        }
        if !self.all_match(catalog) {
            return Err(Refusal::SettingsChanged);
        }
        Ok(())
    }

    /// Only ordinary prompts can be edited or promoted by an agent. A missing
    /// live provider target must never silently turn steering into a restart.
    pub(crate) fn change_queued(
        &mut self,
        catalog: &Catalog,
        number: usize,
        change: QueueChange,
    ) -> Result<(), Refusal> {
        self.check_queue_change(catalog)?;
        let current = self.queue().message(number).ok_or(Refusal::Outdated)?;
        let ordinary = |text: &str| {
            let words = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            !words.starts_with('/') && !words.is_empty() && !text.contains('\0')
        };
        let action = match change {
            QueueChange::Edit(text) => {
                if text.encode_utf16().count() > 100_000 || !ordinary(&text) {
                    return Err(Refusal::Empty);
                }
                Action::RewriteQueued { number, text }
            }
            QueueChange::Cancel => Action::RemoveQueued(number),
            QueueChange::MoveBefore(before) => Action::MoveQueued { number, before },
            QueueChange::Start => {
                if self.queue().place(number) != Some(0)
                    || !matches!(
                        self.state(),
                        crate::thread::State::Done | crate::thread::State::Stopped
                    )
                    || !ordinary(&current.text)
                {
                    return Err(Refusal::Outdated);
                }
                self.check_steer(catalog, None, false)?;
                Action::ResumeQueue
            }
            QueueChange::Steer(run) => {
                let count = self.record().turn_count();
                let index = count.checked_sub(1).ok_or(Refusal::Outdated)?;
                if run != self.record().run_id(index) || !ordinary(&current.text) {
                    return Err(Refusal::Outdated);
                }
                let target = self.queue().live_turn().ok_or(Refusal::Outdated)?;
                Action::SteerQueued {
                    turn: Some(count),
                    target: Some(target.to_owned()),
                    number,
                }
            }
        };
        self.perform(catalog, action).map(|_| ())
    }

    pub(in crate::thread) fn move_queued(
        &mut self,
        catalog: &Catalog,
        number: usize,
        before: Option<usize>,
    ) -> Result<(), Refusal> {
        self.check_queue_change(catalog)?;
        let queue = &mut self.record.queue;
        let from = queue.place(number).ok_or(Refusal::Outdated)?;
        let to = match before {
            Some(other) => queue.place(other).ok_or(Refusal::Outdated)?,
            None => queue.len(),
        };
        if from == to || from + 1 == to {
            return Ok(());
        }
        let entry = queue.messages.remove(from).ok_or(Refusal::Outdated)?;
        queue.messages.insert(to - usize::from(from < to), entry);
        self.save();
        self.changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{history::Record, models::Model, thread::Action};
    use globe_core::{
        runtime::Update,
        session::{Command, Event, SessionId},
    };

    #[test]
    fn reordering_preserves_entries_across_edits_and_restarts_and_rejects_stale_rows() {
        let catalog = Catalog::loading();
        let mut t = Thread::new(Record::new("/example".into()), None, Model::default());
        t.receive(
            &catalog,
            [
                Update::Event(Event::ProcessStarted),
                Update::Event(Event::Sent(Command::Prompt("Go".into()))),
                Update::Event(Event::TurnStarted {
                    session: SessionId::new("s"),
                    model: "test".into(),
                    cwd: "/example".into(),
                }),
            ],
        );
        for text in ["one", "two", "three"] {
            t.enqueue(&catalog, text).unwrap();
        }
        let ids = |q: &Queue| {
            q.pending_entries()
                .map(|(_, id, _, _)| id.to_owned())
                .collect::<Vec<_>>()
        };
        let first = ids(t.queue());
        let reorder = Action::MoveQueued {
            number: 0,
            before: Some(2),
        };
        t.hold_queued(&catalog, Some(1)).unwrap();
        assert_eq!(t.perform(&catalog, reorder.clone()), Err(Refusal::Held));
        t.hold_queued(&catalog, None).unwrap();
        t.record.queue.messages[1].saving = true;
        assert_eq!(t.perform(&catalog, reorder.clone()), Err(Refusal::Sending));
        t.record.queue.messages[1].saving = false;
        assert_eq!(t.move_queued(&catalog, 1, Some(7)), Err(Refusal::Outdated));
        assert_eq!(ids(t.queue()), first);
        t.perform(&catalog, reorder).unwrap();
        t.rewrite_queued(&catalog, 0, "revised").unwrap();
        t.use_selection(&catalog).unwrap();
        let restored: Queue =
            serde_json::from_slice(&serde_json::to_vec(t.queue()).unwrap()).unwrap();
        assert!(restored.paused());
        assert_eq!(
            ids(&restored),
            [first[1].clone(), first[0].clone(), first[2].clone()]
        );
        assert_eq!(
            restored.previews().map(|(_, s, _)| s).collect::<Vec<_>>(),
            ["two", "revised", "three"]
        );
    }
}
