//! Resolve the current provider session like client-runtime/threadWorkflows.
//! A steer is opt-in. It must not silently become a new turn or a queued one.
use crate::{ModelSelection, Provider, Thread, ThreadSummary};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Steering {
    Live,
    InterruptAndRestart,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SteeringTarget {
    pub run_id: String,
    pub mode: Steering,
    session_id: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Session {
    pub id: String,
    provider_instance_id: String,
    model: Option<String>,
    status: String,
    capabilities: Capabilities,
}

#[derive(Clone, Default, Deserialize)]
struct Capabilities {
    #[serde(default)]
    turns: Turns,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Turns {
    supports_active_steering: bool,
    supports_interrupt: bool,
    supports_steering_by_interrupt_restart: bool,
    supports_queued_messages: bool,
    active_steering_accepts_attachments: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProviderThread {
    pub id: String,
    pub provider_session_id: Option<String>,
}

#[derive(Clone, Default)]
pub struct Sessions {
    pub(super) sessions: Vec<Session>,
    pub(super) threads: HashMap<String, String>,
}

impl Sessions {
    pub(super) fn associate(&mut self, thread: ProviderThread) {
        match thread.provider_session_id {
            Some(id) => {
                self.threads.insert(thread.id, id);
            }
            None => {
                self.threads.remove(&thread.id);
            }
        }
    }
    pub(super) fn update(&mut self, session: Session) {
        self.sessions.retain(|s| s.id != session.id);
        self.sessions.push(session);
    }
    pub(super) fn remove(&mut self, id: &str) {
        self.sessions.retain(|s| s.id != id);
    }
}

impl Session {
    fn supports_host_queue(&self, summary: &ThreadSummary) -> bool {
        summary.model_selection.host_agent()
            && summary.runtime_mode == "approval-required"
            && matches!(summary.interaction_mode.as_str(), "default" | "plan")
            && summary.active_provider_thread_id.is_some()
            && self.model.as_ref() == Some(&summary.model_selection.model)
            && self.capabilities.turns.supports_queued_messages
    }
}

impl ThreadSummary {
    pub fn active_host_agent(&self, selected: Option<&ModelSelection>) -> bool {
        self.active_run_id.is_some()
            && (self.model_selection.host_agent()
                || self.model_selection.instance_id == "orbitExternal"
                || selected.is_some_and(ModelSelection::host_agent))
    }
}

impl Thread {
    fn running_session(&self, summary: &ThreadSummary) -> Option<&Session> {
        let run_id = summary.active_run_id.as_ref()?;
        if summary.id != self.id
            || run_id.trim().is_empty()
            || summary.status != "running"
            || summary.latest_run_stop_requested
            || !self.approvals.is_empty()
            || !self.questions.is_empty()
        {
            return None;
        }
        let id = match &summary.active_provider_thread_id {
            Some(thread) => Some(self.sessions.threads.get(thread)?),
            None => None,
        };
        self.sessions.sessions.iter().rev().find(|s| {
            s.provider_instance_id == summary.model_selection.instance_id
                && id.is_none_or(|current| *current == s.id)
                && s.status == "running"
        })
    }

    pub fn can_queue_host_agent(&self, summary: &ThreadSummary, providers: &[Provider]) -> bool {
        self.running_session(summary)
            .is_some_and(|session| session.supports_host_queue(summary))
            && summary
                .model_selection
                .available_host_agent(providers)
                .is_some_and(|agent| {
                    summary.interaction_mode == "default" || agent.show_interaction_mode_toggle
                })
    }

    pub fn steering_target(
        &self,
        summary: &ThreadSummary,
        mode: Steering,
        attachments: bool,
    ) -> Option<SteeringTarget> {
        let run_id = summary.active_run_id.as_ref()?;
        let found = self.running_session(summary)?;
        let turns = &found.capabilities.turns;
        let supported = match mode {
            Steering::Live => {
                turns.supports_active_steering
                    && (!attachments || turns.active_steering_accepts_attachments != Some(false))
            }
            Steering::InterruptAndRestart if summary.active_host_agent(None) => {
                found.supports_host_queue(summary)
                    && turns.supports_interrupt
                    && turns.supports_steering_by_interrupt_restart
            }
            Steering::InterruptAndRestart => {
                turns.supports_interrupt
                    && (turns.supports_steering_by_interrupt_restart
                        || turns.supports_queued_messages)
            }
        };
        supported.then(|| SteeringTarget {
            run_id: run_id.clone(),
            mode,
            session_id: found.id.clone(),
        })
    }
}
