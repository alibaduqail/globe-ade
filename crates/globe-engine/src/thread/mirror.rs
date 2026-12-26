//! What keeps a copy of a thread the same as the thread. A window linked to an
//! engine reads its copies, and only the engine changes the original. The copy
//! takes the same events through [`Session::apply`](globe_core::session::Session::apply),
//! and the rest as it is.

use super::{Agent, Thread, checkout::Preparation, checkout::Step, queue::Course};
use crate::{
    history::{Outline, Record},
    models::Model,
};
use globe_core::{
    runtime::{Permissions, Settings},
    session::{Command, Event, Grant, Passing, Request},
};
use serde::{Deserialize, Serialize};

/// What a thread holds outside its record, as a copy needs it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Live {
    queue: Course,
    agent: Option<Running>,
    pending: Option<Command>,
    stopping: bool,
    opening: bool,
    preparing: Option<Step>,
    repository: bool,
    held: bool,
    error: Option<String>,
    gone: Option<String>,
    no_commit: bool,
    notice: Option<String>,
    save_error: Option<String>,
    lost: bool,
    lost_to_codex: Option<Permissions>,
    taken_time: Option<u64>,
    limited_until: Option<(Model, u64)>,
    asked_ms: Option<u64>,
    default_model: Model,
    instructions: Option<bool>,
}

/// The running agent, without its process.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Running {
    id: u64,
    model: Model,
    settings: Settings,
    allowed: Vec<Grant>,
    forget: bool,
}

impl Thread {
    pub(crate) fn live(&self) -> Live {
        // Every field is named, so that a new one can't be missed.
        let Self {
            record,
            flight: _,
            delivered: _,
            log: _,
            default_model,
            instructions,
            archive: _,
            agent,
            agents: _,
            pending,
            stopping,
            opening,
            preparing,
            repository,
            held,
            error,
            gone,
            no_commit,
            notice,
            save_error,
            dirty: _,
            unsaved: _,
            last_save: _,
            retiring: _,
            executable: _,
            outfit: _,
            given: _,
            effects: _,
            lost,
            tap: _,
            far: _,
            kept: _,
            keeping: _,
            keep_later: _,
            counted_at: _,
            lost_to_codex,
            taken_time,
            limited_until,
            asked_ms,
        } = self;
        Live {
            queue: record.queue.course(),
            agent: agent.as_ref().map(|agent| Running {
                id: agent.id,
                model: agent.model.clone(),
                settings: agent.settings.clone(),
                allowed: agent.allowed.clone(),
                forget: agent.forget,
            }),
            pending: pending.clone(),
            stopping: *stopping,
            opening: *opening,
            preparing: preparing.as_ref().map(Preparation::step),
            repository: *repository,
            held: *held,
            error: error.clone(),
            gone: gone.clone(),
            no_commit: *no_commit,
            notice: notice.clone(),
            save_error: save_error.clone(),
            lost: *lost,
            lost_to_codex: *lost_to_codex,
            taken_time: *taken_time,
            limited_until: limited_until.clone(),
            asked_ms: *asked_ms,
            default_model: default_model.clone(),
            instructions: *instructions,
        }
    }

    /// For a copy, which has no agent of its own.
    pub(crate) fn set_live(&mut self, live: Live) {
        self.record.queue.set_course(live.queue);
        self.agent = live.agent.map(|agent| Agent {
            id: agent.id,
            model: agent.model,
            settings: agent.settings,
            allowed: agent.allowed,
            forget: agent.forget,
            runtime: None,
            // Closed: a copy hears its events from the engine.
            updates: async_channel::bounded(1).1,
        });
        self.pending = live.pending;
        self.stopping = live.stopping;
        self.opening = live.opening;
        self.preparing = live.preparing.map(Preparation::Elsewhere);
        self.repository = live.repository;
        self.held = live.held;
        self.error = live.error;
        self.gone = live.gone;
        self.no_commit = live.no_commit;
        self.notice = live.notice;
        self.save_error = live.save_error;
        self.lost = live.lost;
        self.lost_to_codex = live.lost_to_codex;
        self.taken_time = live.taken_time;
        self.limited_until = live.limited_until;
        self.asked_ms = live.asked_ms;
        self.default_model = live.default_model;
        self.instructions = live.instructions;
    }

    /// Starts or stops keeping events for a copy.
    pub(crate) fn tap(&mut self, on: bool) {
        self.tap = on.then(Vec::new);
    }

    pub(crate) fn take_tapped(&mut self) -> Vec<Event> {
        self.tap.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub(crate) fn mirror_event(&mut self, event: Event) {
        self.record.session.apply(event);
    }

    /// Takes every field of the record but its transcript.
    pub(crate) fn mirror_head(&mut self, mut head: Record) {
        head.session = std::mem::take(&mut self.record.session);
        head.outline = self.record.outline.take();
        self.mirror_whole(head);
    }

    /// The queue's course comes with the rest of what is live, or first by itself.
    pub(crate) fn mirror_whole(&mut self, mut record: Record) {
        record.saved = self.record.saved;
        record.queue.set_course(self.record.queue.course());
        self.record = record;
    }

    /// A message goes by its number, so the prompts must never be here without theirs.
    pub(crate) fn mirror_queue(&mut self, live: &Live) {
        self.record.queue.set_course(live.queue.clone());
    }

    /// Takes the outline of a transcript that the copy doesn't have. Returns
    /// whether it is a new one.
    pub(crate) fn mirror_outline(&mut self, outline: Outline) -> bool {
        let new = self.record.outline.as_ref().is_some_and(|o| *o != outline);
        if new {
            self.record.outline = Some(outline);
        }
        new
    }

    pub(crate) fn mirror_passing(&mut self, passing: Passing) {
        let session = std::mem::take(&mut self.record.session);
        self.record.session = session.with_passing(passing);
    }

    pub(crate) fn mirror_requests(&mut self, requests: Vec<Request>) {
        let session = std::mem::take(&mut self.record.session);
        self.record.session = session.with_requests(requests);
    }

    /// Writes out what a gone window left unsaved.
    pub(crate) fn release_window(&mut self) {
        self.release_queued();
        self.set_held(false);
        self.tap(false);
        self.save_if_dirty();
    }
}
