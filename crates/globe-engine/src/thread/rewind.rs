//! One reviewed edit of an idle local conversation. The host reconstructs the
//! prompt and the retained prefix from its own record.
use super::{Effect, Message, Record, Thread, Visibility};
use crate::history::millis;
use serde::{Deserialize, Serialize};
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Point {
    thread: String,
    turn: usize,
    events: u64,
    count: usize,
}

#[derive(Clone)]
pub struct Review {
    point: Point,
    prompt: Message,
    at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    point: Point,
    at_ms: u64,
    pub(crate) files: Option<[u8; 32]>,
}

pub struct Restore {
    pub paths: Vec<String>,
    pub request: Request,
}

impl Request {
    pub(crate) fn turn(&self) -> usize {
        self.point.turn
    }
}

impl Review {
    pub fn current(&self, thread: &Thread) -> bool {
        thread
            .review_rewind(self.point.turn)
            .is_ok_and(|now| now.point == self.point && now.prompt == self.prompt)
    }

    pub fn prompt(&self) -> &Message {
        &self.prompt
    }

    pub fn removed(&self) -> usize {
        self.point.count - self.point.turn
    }

    pub fn keep_files(&self) -> Request {
        Request {
            point: self.point.clone(),
            at_ms: self.at_ms,
            files: None,
        }
    }
}

const CHANGED: &str = "The conversation or draft changed. Review the prompt again.";

impl Thread {
    pub fn review_rewind(&self, turn: usize) -> Result<Review, String> {
        let record = &self.record;
        if self.archive.is_none()
            || !record.valid_id()
            || !record.opened()
            || record.visibility != Visibility::Visible
        {
            return Err("Open the saved conversation to edit this prompt.".into());
        }
        if self.at_work()
            || self.held()
            || self.keeping.is_some()
            || self.flight.is_some()
            || !record.queue.is_empty()
            || record.goes_on_ms.is_some()
        {
            return Err("Wait for this thread to finish and clear any queued prompts.".into());
        }
        if record.origin.is_some()
            || record.board_agent().is_some()
            || record.delegation().is_some()
            || record.side_chat_parent().is_some()
            || record.parent().is_some_and(|parent| turn < parent.turn)
            || record
                .sources
                .get(&turn)
                .is_some_and(|source| source.external_author.is_some())
        {
            return Err("Only prompts sent in this local thread can be edited.".into());
        }
        if self.save_error.is_some() {
            return Err("Fix the thread’s save error before editing a prompt.".into());
        }
        let item = record.session.turns().get(turn).ok_or(CHANGED)?;
        let prompt = Message {
            text: item.prompt.clone().ok_or(CHANGED)?,
            pictures: item.pictures.clone(),
        };
        let draft = record.draft_message();
        if draft != Message::default() && draft != prompt {
            return Err("Stash or clear the current draft before editing this prompt.".into());
        }
        Ok(Review {
            point: Point {
                thread: record.id.clone(),
                turn,
                events: record.session.event_count(),
                count: record.turn_count(),
            },
            prompt,
            at_ms: millis(SystemTime::now()),
        })
    }

    pub(crate) fn reserve_rewind(&mut self, request: &Request) -> Result<Record, String> {
        let turn = request.point.turn;
        let current = self.review_rewind(turn)?;
        if current.point != request.point
            || current.prompt != self.record.draft_message()
            || current
                .at_ms
                .checked_sub(request.at_ms)
                .is_none_or(|elapsed| elapsed > 300_000)
        {
            return Err(CHANGED.into());
        }
        let mut edited = self.record.clone();
        edited.session = edited.session.rewound_before(turn);
        edited.sources.retain(|index, _| *index < turn);
        for source in edited.sources.values_mut() {
            source.session = None;
            source.reached = None;
        }
        edited.fork = None;
        // Keep the remote receipt, but don't associate it with a future replacement turn.
        for delivery in &mut edited.deliveries {
            if delivery.turn.is_some_and(|index| index >= turn) {
                delivery.turn = None;
                delivery.followup = None;
            }
        }
        edited.unread = false;
        edited.settled = false;
        edited.touch();
        self.agent = None;
        self.rewinding = true;
        self.changed();
        Ok(edited)
    }

    pub(crate) fn finish_rewind(&mut self, edited: Option<Record>) {
        self.rewinding = false;
        if let Some(edited) = edited {
            // Quiet window updates (most importantly typing) can arrive during a save.
            self.record.session = edited.session;
            self.record.sources = edited.sources;
            self.record.fork = None;
            self.record.deliveries = edited.deliveries;
            self.record.unread = false;
            self.record.settled = false;
            self.record.updated_ms = edited.updated_ms;
            self.unsaved.clear();
            self.suggestion = None;
            self.kept = None;
            self.lost = false;
            self.taken_time = None;
            self.log = None;
            self.clear_error();
            self.effects.push(Effect::Opened);
        }
        self.save_if_dirty();
        self.changed();
    }
}
