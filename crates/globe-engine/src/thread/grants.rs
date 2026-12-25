//! What the running agent no longer asks about. The person at the computer
//! gives it from a request. It is kept with the agent's process, so whatever
//! ends the process forgets it, and none of it is saved. As in `permissions`,
//! the method that gives one is private to `thread`, so no client's code can
//! call it, and only [`Thread::perform`] carries it out.

use super::{Refusal, Thread};
use globe_core::session::{Ask, Command, Decision, Grant, RequestId};

impl Thread {
    /// What the running agent holds. Empty once its process is told to end.
    /// Whether the current agent has a session grant.
    pub fn has_session_grants(&self) -> bool {
        self.far
            .as_ref()
            .map_or_else(|| !self.allowed().is_empty(), |far| far.allowed_for_session)
    }

    pub fn allowed(&self) -> &[Grant] {
        self.agent.as_ref().map_or(&[], |agent| &agent.allowed)
    }

    /// Allows the request, and what it offers, for as long as the process runs.
    pub(super) fn allow_for_session_at_the_computer(
        &mut self,
        id: &RequestId,
    ) -> Result<(), Refusal> {
        self.answerable(id)?;
        let asked = self.record.session.request(id).map(|request| &request.ask);
        let Some(Ask::Permission { input, grants, .. }) = asked else {
            return Err(Refusal::NotOpen);
        };
        if grants.is_empty() {
            return Err(Refusal::NotOpen);
        }
        let decision = Decision::AllowForSession {
            input: input.clone(),
            grants: grants.clone(),
        };
        self.send(Command::Answer {
            request: id.clone(),
            decision,
        })
    }

    /// Notes what the agent has now been given.
    pub(super) fn remember_grants(&mut self, grants: &[Grant]) {
        // One whose process was told to end holds nothing any more.
        if let Some(agent) = &mut self.agent
            && agent.runtime.is_some()
        {
            for grant in grants {
                if !agent.allowed.contains(grant) {
                    agent.allowed.push(grant.clone());
                }
            }
        }
    }

    /// Ends the idle agent, with what it was allowed and what it left running.
    /// The next prompt starts a new one, which asks again.
    pub(super) fn ask_again(&mut self) -> Result<(), Refusal> {
        if self.replying() {
            return Err(Refusal::Busy);
        }
        self.end_agent();
        self.changed();
        Ok(())
    }
}
