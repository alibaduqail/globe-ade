//! What the agent may do without asking. Anyone may set it with a thread's first
//! prompt. After that only the person at the computer may change it. The method
//! for that is private to `thread`, so no client's code can call it, and only
//! [`Thread::perform`] carries it out.

use super::{Refusal, Thread};
use crate::accounts::Provider;
use globe_core::runtime::{Own, Permissions};

impl Thread {
    /// Sets the mode of a thread that has not started. This is what a client may
    /// call: it refuses once the thread has a turn.
    pub(crate) fn set_first_permissions(
        &mut self,
        permissions: Permissions,
    ) -> Result<(), Refusal> {
        if !self.record.unsent() {
            return Err(Refusal::Sent);
        }
        if self.busy() {
            return Err(Refusal::Busy);
        }
        self.put_permissions(permissions);
        Ok(())
    }

    /// Whether the person at the computer can change the mode. A prompt on its
    /// way through the worktree check keeps what it was sent with.
    pub fn can_change_permissions(&self) -> bool {
        self.preparing.is_none()
    }

    /// Changes the mode from the next prompt on. A running reply keeps its own.
    pub(super) fn change_permissions_at_the_computer(
        &mut self,
        permissions: Permissions,
    ) -> Result<(), Refusal> {
        if !self.can_change_permissions() {
            return Err(Refusal::Busy);
        }
        // Queued prompts were written for the old one.
        if self.record.permissions != permissions && !self.record.queue.is_empty() {
            self.record.queue.paused = true;
        }
        self.put_permissions(permissions);
        Ok(())
    }

    fn put_permissions(&mut self, permissions: Permissions) {
        let codex = self.choice().provider == Provider::Codex;
        if codex && permissions == Permissions::Plan {
            return;
        }
        if self.record.permissions != permissions {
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
        let agent = self.agent.as_mut();
        let Some(agent) = agent.filter(|a| a.settings.permissions == Permissions::Plan) else {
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

    /// Codex has no such thing, and must not look as if it did.
    pub(super) fn plan_only_with_claude(&mut self) {
        if self.choice().provider == Provider::Codex && self.record.permissions == Permissions::Plan
        {
            self.record.permissions = Permissions::Manual;
            self.dirty = true;
        }
    }

    /// An agent keeps the permissions it started with, and what it was allowed
    /// since, and can start a turn by itself. So one whose permissions aren't
    /// the thread's, or whose grants a change of them ends, ends as soon as it
    /// has nothing to finish, also not in the background.
    pub(super) fn retire_agent(&mut self) {
        let chosen = self.record.permissions;
        if !self.at_work()
            && self
                .agent
                .as_ref()
                .is_some_and(|agent| agent.settings.permissions != chosen || agent.forget)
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
