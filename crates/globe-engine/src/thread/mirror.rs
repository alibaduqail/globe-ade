//! What keeps a copy of a thread the same as the thread. A window linked to an
//! engine reads its copies, and only the engine changes the original. The copy
//! takes the same events through [`Session::apply`](globe_core::session::Session::apply),
//! and the rest as it is.

use super::{Agent, Thread, checkout::Preparation, checkout::Step, queue::Course};
use crate::{
    history::{Outline, Record},
    links::guide::Run,
    models::Model,
};
use globe_core::runtime::acp::Commands;
use globe_core::{
    runtime::{Permissions, Settings},
    session::{Command, Event, Grant, Passing},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

/// What a thread holds outside its record, as a copy needs it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Live {
    queue: Course,
    group_revision: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    guide_runs: BTreeMap<String, Box<Run>>,
    agent: Option<Running>,
    pending: Option<Command>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suggestion: Option<String>,
    stopping: bool,
    #[serde(default)]
    delegating: bool,
    #[serde(default)]
    rewinding: bool,
    opening: bool,
    preparing: Option<Step>,
    keeping: Option<usize>,
    repository: bool,
    #[serde(default)]
    direct_checkout: bool,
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
    #[serde(default, with = "commands")]
    commands: Option<Arc<Commands>>,
    allowed: Vec<Grant>,
    forget: bool,
}

mod commands {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        value: &Option<Arc<Commands>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.as_deref().serialize(serializer)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Arc<Commands>>, D::Error> {
        Ok(Option::<Commands>::deserialize(deserializer)?.map(Arc::new))
    }
}

impl Thread {
    pub(crate) fn live(&self) -> Live {
        // Every field is named, so that a new one can't be missed.
        let Self {
            record,
            group_revision,
            flight: _,
            on_finish: _,
            delivered: _,
            log: _,
            default_model,
            instructions,
            archive: _,
            agent,
            agents: _,
            pending,
            merge: _,
            suggestion,
            pending_answer: _,
            stopping,
            delegating,
            opening,
            preparing,
            repository,
            direct_checkout,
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
            rewinding,
            executable: _,
            effects: _,
            lost,
            tap: _,
            kept: _,
            keeping,
            counted_at: _,
            lost_to_codex,
            taken_time,
            limited_until,
            asked_ms,
        } = self;
        Live {
            queue: record.queue.course(),
            group_revision: *group_revision,
            guide_runs: record
                .links
                .iter()
                .filter_map(|link| {
                    let run = link.generating.as_ref()?;
                    Some((link.url.clone(), run.clone()))
                })
                .collect(),
            agent: agent.as_ref().map(|agent| Running {
                id: agent.id,
                model: agent.model.clone(),
                settings: agent.settings.clone(),
                commands: self.acp_commands(&agent.model),
                allowed: agent.allowed.clone(),
                forget: agent.forget,
            }),
            pending: pending.clone(),
            suggestion: suggestion.clone(),
            stopping: *stopping,
            delegating: *delegating,
            rewinding: *rewinding,
            opening: *opening,
            preparing: preparing.as_ref().map(Preparation::step),
            keeping: *keeping,
            repository: *repository,
            direct_checkout: *direct_checkout,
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
    pub(crate) fn set_live(&mut self, mut live: Live) {
        self.record.queue.set_course(live.queue);
        self.group_revision = live.group_revision;
        for link in &mut self.record.links {
            link.generating = live.guide_runs.remove(&link.url);
        }
        self.agent = live.agent.map(|agent| Agent {
            id: agent.id,
            model: agent.model,
            settings: agent.settings,
            allowed: agent.allowed,
            forget: agent.forget,
            runtime: None,
            gateway: None,
            mirrored_commands: agent.commands,
            last_brief: None,
            // Closed: a copy hears its events from the engine.
            updates: async_channel::bounded(1).1,
        });
        self.pending = live.pending;
        self.suggestion = live.suggestion;
        self.stopping = live.stopping;
        self.delegating = live.delegating;
        self.rewinding = live.rewinding;
        self.opening = live.opening;
        self.preparing = live.preparing.map(Preparation::Elsewhere);
        self.keeping = live.keeping;
        self.repository = live.repository;
        self.direct_checkout = live.direct_checkout;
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
        if record.turn_count() < self.record.turn_count() {
            self.log = None;
        }
        record.saved = self.record.saved;
        record.queue.set_course(self.record.queue.course());
        // A record-only update omits unchanged live state, including active tours.
        for prior in &mut self.record.links {
            if let Some(run) = prior.generating.take()
                && let Some(link) = record.links.iter_mut().find(|link| link.same(prior))
            {
                link.generating = Some(run);
            }
        }
        self.record = record;
    }

    /// A message goes by its number, so the prompts must never be here without theirs.
    pub(crate) fn mirror_queue(&mut self, live: &Live) {
        self.record.queue.set_course(live.queue.clone());
    }

    /// The transcript and its pending snapshot must reach observers together,
    /// even when a local action supersedes the rest of the host's update.
    pub(crate) fn mirror_pending_capture(&mut self, live: &Live) {
        if live.keeping.is_some() {
            self.keeping = live.keeping;
        }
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

    /// Writes out what a gone window left unsaved.
    pub(crate) fn release_window(&mut self) {
        self.release_queued();
        self.set_held(false);
        self.tap(false);
        self.save_if_dirty();
    }
}
