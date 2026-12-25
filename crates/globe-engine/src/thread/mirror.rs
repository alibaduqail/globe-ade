//! What keeps a copy of a thread the same as the thread. A window linked to an
//! engine reads its copies, and only the engine changes the original. The copy
//! takes the same events through [`Session::apply`](globe_core::session::Session::apply),
//! and the rest as it is.

use super::{Agent, Queue, Thread, checkout::Preparation, checkout::Step};
use crate::{history::Record, models::Model};
use globe_core::{
    runtime::Settings,
    session::{Command, Event, Request, Session},
};
use serde::{Deserialize, Serialize};

/// What a thread holds outside its record, as a copy needs it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Live {
    queue: Queue,
    /// The number, model and settings of the running agent.
    agent: Option<(u64, Model, Settings)>,
    pending: Option<Command>,
    stopping: bool,
    preparing: Option<Step>,
    repository: bool,
    held: bool,
    unread: bool,
    error: Option<String>,
    save_error: bool,
    lost: bool,
    default_model: Model,
}

impl Thread {
    pub(crate) fn live(&self) -> Live {
        // Every field is named, so that a new one can't be missed.
        let Self {
            record: _,
            flight: _,
            delivered: _,
            log: _,
            default_model,
            archive: _,
            queue,
            agent,
            agents: _,
            pending,
            stopping,
            preparing,
            repository,
            held,
            unread,
            error,
            save_error,
            dirty: _,
            last_save: _,
            retiring: _,
            executable: _,
            outfit: _,
            given: _,
            effects: _,
            lost,
            tap: _,
        } = self;
        Live {
            queue: queue.clone(),
            agent: agent
                .as_ref()
                .map(|a| (a.id, a.model.clone(), a.settings.clone())),
            pending: pending.clone(),
            stopping: *stopping,
            preparing: preparing.as_ref().map(Preparation::step),
            repository: *repository,
            held: *held,
            unread: *unread,
            error: error.clone(),
            save_error: *save_error,
            lost: *lost,
            default_model: default_model.clone(),
        }
    }

    /// For a copy, which has no agent of its own.
    pub(crate) fn set_live(&mut self, live: Live) {
        self.queue = live.queue;
        self.agent = live.agent.map(|(id, model, settings)| Agent {
            id,
            model,
            settings,
            runtime: None,
            // Closed: a copy hears its events from the engine.
            updates: async_channel::bounded(1).1,
        });
        self.pending = live.pending;
        self.stopping = live.stopping;
        self.preparing = live.preparing.map(Preparation::of);
        self.repository = live.repository;
        self.held = live.held;
        self.unread = live.unread;
        self.error = live.error;
        self.save_error = live.save_error;
        self.lost = live.lost;
        self.default_model = live.default_model;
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

    /// Takes every field of the record but its session.
    pub(crate) fn mirror_head(&mut self, mut head: Record) {
        head.session = std::mem::replace(&mut self.record.session, Session::new());
        head.saved = self.record.saved;
        self.record = head;
    }

    pub(crate) fn mirror_whole(&mut self, mut record: Record) {
        record.saved = self.record.saved;
        self.record = record;
    }

    pub(crate) fn mirror_requests(&mut self, requests: Vec<Request>) {
        let session = std::mem::replace(&mut self.record.session, Session::new());
        self.record.session = session.with_requests(requests);
    }

    /// Writes out what a gone window left unsaved.
    pub(crate) fn release_window(&mut self) {
        self.set_held(false);
        self.tap(false);
        self.save_if_dirty();
    }
}
