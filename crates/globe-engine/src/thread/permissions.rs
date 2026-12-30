//! What the agent may do without asking. Anyone may set it with a thread's first
//! prompt. After that only the person at the computer may change it. The method
//! for that is private to `thread`, so no client's code can call it, and only
//! [`Thread::perform`] carries it out.

use super::{Refusal, Thread};
use crate::{accounts::Provider, models::Catalog};
use globe_core::policy;
use globe_core::runtime::{InteractionMode, Own, Permissions};

impl Thread {
    pub(crate) fn peer_access(&self) -> Option<&crate::mcp_gateway::Peers> {
        self.agent.as_ref()?.gateway.as_ref()?.peers.as_ref()
    }

    fn revoke_peers(&mut self) {
        if let Some(agent) = &mut self.agent
            && let Some(gateway) = &mut agent.gateway
            && gateway.peers.take().is_some()
        {
            agent.forget = true;
        }
    }

    pub(crate) fn agent_modes(&self) -> Option<(Permissions, InteractionMode)> {
        self.agent
            .as_ref()
            .map(|agent| (agent.settings.permissions, agent.settings.interaction))
    }

    pub(crate) fn request_workflow_stop(
        &self,
        id: &str,
    ) -> Result<globe_core::runtime::WorkflowReceipt, String> {
        let Some(agent) = self
            .agent
            .as_ref()
            .filter(|a| a.model.provider == Provider::Claude)
        else {
            return Err("No Claude workflow is running here.".into());
        };
        if self.stopping()
            || self.held()
            || !self.open()
            || self.record.board_agent().is_some()
            || self.record.visibility == super::Visibility::Archived
            || !self
                .record
                .session
                .background()
                .iter()
                .any(|t| t.workflow && t.id.as_str() == id)
        {
            return Err("That workflow is no longer active.".into());
        }
        agent
            .runtime
            .as_ref()
            .ok_or("The Claude session ended.")?
            .stop_workflow(id)
    }

    /// Sets the mode of a thread that has not started. This is what a client may
    /// call: it refuses once the thread has a turn.
    pub(crate) fn set_first_permissions(
        &mut self,
        permissions: Permissions,
    ) -> Result<(), Refusal> {
        if self.record.board_agent().is_some() || !self.record.unsent() {
            return Err(Refusal::Sent);
        }
        if self.busy() {
            return Err(Refusal::Busy);
        }
        policy::current()
            .check_mode(permissions)
            .map_err(Refusal::Failed)?;
        self.put_permissions(permissions);
        Ok(())
    }

    /// Whether the person at the computer can change the mode. A prompt on its
    /// way through the worktree check keeps what it was sent with.
    pub fn can_change_permissions(&self) -> bool {
        self.record.board_agent().is_none() && self.preparing.is_none()
    }

    /// Changes the mode from the next prompt on. A running reply keeps its own.
    pub(super) fn change_permissions_at_the_computer(
        &mut self,
        permissions: Permissions,
    ) -> Result<(), Refusal> {
        if !self.can_change_permissions() {
            return Err(Refusal::Busy);
        }
        policy::current()
            .check_mode(permissions)
            .map_err(Refusal::Failed)?;
        // Queued prompts were written for the old one.
        if self.record.permissions != permissions && !self.record.queue.is_empty() {
            self.record.queue.paused = true;
        }
        self.put_permissions(permissions);
        Ok(())
    }

    pub fn offers_plan(&self, catalog: &Catalog) -> bool {
        self.choice().provider != Provider::Acp
            || self.record.interaction == InteractionMode::Plan
            || catalog
                .command_for(self.choice())
                .is_some_and(|agent| agent.supports_plan())
    }

    pub(super) fn set_interaction(
        &mut self,
        catalog: &Catalog,
        mode: InteractionMode,
    ) -> Result<(), Refusal> {
        if !self.can_change_permissions() {
            return Err(Refusal::Busy);
        }
        if mode == InteractionMode::Plan && !self.offers_plan(catalog) {
            return Err(Refusal::Failed(
                "This ACP agent did not offer Plan mode.".into(),
            ));
        }
        if self.record.interaction != mode {
            if self.choice().provider == Provider::Acp {
                if self.at_work() {
                    return Err(Refusal::Busy);
                }
                // ACP has no portable identifier for the agent's normal mode.
                // Leave Plan in a fresh session with the usual transcript handoff.
                if mode == InteractionMode::Default
                    && let Some((&index, last)) = self.record.sources.last_key_value()
                    && last.model.same_provider(self.choice())
                {
                    self.start_fresh(index)?;
                }
            }
            if !self.record.queue.is_empty() {
                self.record.queue.paused = true;
            }
            self.revoke_peers();
            self.record.interaction = mode;
            self.retire_agent();
            self.clear_error();
            self.save();
            self.changed();
        }
        Ok(())
    }

    fn put_permissions(&mut self, permissions: Permissions) {
        self.lost_to_codex = None;
        let provider = self.choice().provider;
        if (provider == Provider::Acp && permissions != Permissions::Manual)
            || (provider == Provider::Codex && permissions.only_claude())
        {
            return;
        }
        if self.record.permissions != permissions {
            self.revoke_peers();
            self.record.permissions = permissions;
            // Also when it changes back before the agent has ended.
            if let Some(agent) = &mut self.agent {
                agent.forget |= !agent.allowed.is_empty();
            }
            self.retire_agent();
            self.clear_error();
            self.save();
            self.changed();
        }
    }

    /// The user agreed to a plan, so an agent on **Plan first** goes on as on
    /// **Manual**, and so does everything that was written while it planned. An agent
    /// on another mode can plan by itself. That changes no choice of the user's.
    pub(super) fn begin_after_plan(&mut self, with_edits: bool) {
        let go_on = |permissions: &mut Permissions| {
            if *permissions == Permissions::Plan {
                *permissions = Permissions::Manual;
            }
        };
        if let Some(agent) = self.agent.as_mut()
            && agent.settings.interaction == InteractionMode::Plan
        {
            // Claude returns to its normal mode on approval. A later send rechecks
            // the independently selected permissions and starts a fresh CLI if needed.
            agent.settings.interaction = InteractionMode::Default;
            agent.settings.permissions = Permissions::Manual;
            self.record.interaction = InteractionMode::Default;
            if !self.record.queue.is_empty() {
                self.record.goes_on_ms = None;
                self.record.queue.paused = true;
            }
            self.dirty = true;
            self.changed();
            return;
        }
        let Some(agent) = self
            .agent
            .as_mut()
            .filter(|a| a.settings.permissions == Permissions::Plan)
        else {
            return;
        };
        go_on(&mut agent.settings.permissions);
        go_on(&mut self.record.permissions);
        // The user allowed edits for the plan on screen, and not for these.
        if with_edits && self.record.queue.holds(Permissions::Plan) {
            self.record.goes_on_ms = None;
            self.record.queue.paused = true;
        }
        self.record.queue.go_on(go_on);
        self.dirty = true;
        self.changed();
    }

    /// Codex has no such thing, and must not look as if it did. A thread that nobody has
    /// begun has it again once it goes back to Claude Code.
    pub(super) fn fit_provider_modes(&mut self) {
        let record = &mut self.record;
        let codex = record
            .model
            .as_ref()
            .unwrap_or(&self.default_model)
            .provider
            == Provider::Codex;
        let chosen = record.permissions;
        if record
            .model
            .as_ref()
            .unwrap_or(&self.default_model)
            .provider
            == Provider::Acp
        {
            if chosen != Permissions::Manual {
                if chosen == Permissions::Plan {
                    record.interaction = InteractionMode::Plan;
                }
                record.permissions = Permissions::Manual;
                record.started_on = Permissions::Manual;
                self.dirty = true;
            }
            self.lost_to_codex = None;
            return;
        }
        if codex && chosen.only_claude() {
            record.permissions = Permissions::Manual;
            self.lost_to_codex = Some(chosen);
            // Then this is no choice of the user's.
            if record.started_on == chosen {
                record.started_on = Permissions::Manual;
            }
            self.dirty = true;
        } else if !codex
            && let Some(lost) = self.lost_to_codex.take()
            && record.unsent()
        {
            if record.started_on == record.permissions {
                record.started_on = lost;
            }
            record.permissions = lost;
            self.dirty = true;
        }
    }

    /// The thread stays on what it shows now, whatever model comes next.
    pub(crate) fn forget_lost_permissions(&mut self) {
        self.lost_to_codex = None;
    }

    /// The space starts its threads on something else now. One that nobody has begun
    /// follows, unless the user chose something else for it.
    pub fn start_on(&mut self, permissions: Permissions) {
        if self.record.board_agent().is_none() && self.vacant() {
            let permissions = policy::current().runtime_default(Some(permissions));
            let codex = self.choice().provider == Provider::Codex;
            let lacks =
                (codex && permissions.only_claude()) || self.choice().provider == Provider::Acp;
            let able = if lacks {
                Permissions::Manual
            } else {
                permissions
            };
            self.record.started_on = able;
            self.put_permissions(able);
            self.lost_to_codex = (codex && lacks).then_some(permissions);
        }
    }

    /// An agent keeps the permissions it started with, and what it was allowed
    /// since, and can start a turn by itself. So one whose permissions aren't
    /// the thread's, or whose grants a change of them ends, ends as soon as it
    /// has nothing to finish, also not in the background.
    pub(super) fn retire_agent(&mut self) {
        let chosen = self.record.permissions;
        if !self.at_work()
            && self.agent.as_ref().is_some_and(|agent| {
                agent.settings.permissions != chosen
                    || agent.settings.interaction != self.record.interaction
                    || agent.forget
            })
        {
            self.agent = None;
        }
    }

    /// An agent also keeps what it was given of the user's own setup, and hooks and
    /// MCP servers are programs that run. So one that has another part of it than the
    /// user now allows ends in the same way. Returns whether it did.
    pub(crate) fn retire_setup(&mut self, own: Own) -> bool {
        let other = self.agent.as_ref().is_some_and(|agent| {
            agent.model.provider == Provider::Claude && agent.settings.own != own
        });
        let ends = other && !self.at_work();
        if ends {
            self.agent = None;
            self.changed();
        }
        ends
    }

    /// The permissions of what still runs, when the next prompt's are different.
    pub fn still_running_on(&self) -> Option<Permissions> {
        let agent = self.agent.as_ref().filter(|_| self.at_work())?;
        let running = agent.settings.permissions;
        (running != self.record.permissions).then_some(running)
    }
}
