use super::{attached, request};
use crate::thread::{State, Thread};
use globe_core::{
    policy::{self, Capability},
    portable::{Exchange, ThreadCopy, shareable_text},
    readable::visible,
    session::{BlockState, ItemContent, Outcome, TurnState},
};

enum CopyScope {
    Conversation,
    Child,
    Repository(usize),
}

impl Thread {
    /// An explicit copy can be reviewed before any network request. Use
    /// only the final answer, excluding tool transcripts and commentary.
    pub fn portable_copy(&self) -> Result<ThreadCopy, String> {
        self.idle_copy(CopyScope::Conversation)
    }

    fn idle_copy(&self, scope: CopyScope) -> Result<ThreadCopy, String> {
        policy::current().require(Capability::LinkedEnvironments)?;
        if !self.shares_history() {
            return Err("Turn on history transfer before copying this conversation.".into());
        }
        if !self.open()
            || !self.record().opened()
            || self.at_work()
            || self.held()
            || !self.queue().is_empty()
            || !matches!(
                self.state(),
                State::Done | State::Stopped | State::Failed | State::CutOff
            )
        {
            return Err("Open an idle conversation with no queued messages to copy it.".into());
        }
        self.completed_copy(scope)
    }

    pub(crate) fn valid_continuation(text: &str) -> bool {
        shareable_text(text)
            && text.encode_utf16().count() <= 120_000
            && visible(text) == text
            && super::blocked(text).is_none()
            && attached::pasted_files(text).next().is_none()
    }

    pub(crate) fn peer_copy(&self, child: Option<&Self>) -> Result<ThreadCopy, String> {
        policy::current().require(Capability::LinkedEnvironments)?;
        if !self.shares_history()
            || !self.open()
            || !self.record().opened()
            || self.held()
            || !self.queue().is_empty()
        {
            return Err(
                "Enable history transfer and resolve queued messages before handoff.".into(),
            );
        }
        match child {
            Some(child) => child.idle_copy(CopyScope::Child),
            None => self.completed_copy(CopyScope::Conversation),
        }
    }

    pub(crate) fn repository_copy(&self, through: usize) -> Result<ThreadCopy, String> {
        if !self.shares_history()
            || self.record().worktree().is_some()
            || self.record().parent().is_some()
        {
            return Err("Choose a project-folder conversation with history enabled.".into());
        }
        self.completed_copy(CopyScope::Repository(through))
    }

    fn completed_copy(&self, scope: CopyScope) -> Result<ThreadCopy, String> {
        // A fork stores its parent's turns at the front of its own session.
        let all = self.record().session.turns();
        let turns = match scope {
            CopyScope::Conversation => Some(all),
            CopyScope::Child => all.get(self.record().parent().map_or(0, |p| p.turn)..),
            CopyScope::Repository(through) => all.get(..=through),
        }
        .ok_or("The inherited conversation is incomplete.")?;
        let exchange = |turn: &std::sync::Arc<globe_core::session::Turn>| {
            if !matches!(turn.state, TurnState::Finished(Outcome::Completed)) {
                return None;
            }
            let prompt = request(turn.prompt.as_deref()?);
            if super::command(prompt) {
                return None;
            }
            let last = turn.items.last()?;
            let ItemContent::Text(reply) = &last.content else {
                return None;
            };
            if last.state != BlockState::Completed {
                return None;
            }
            let (user, _) = attached::split(prompt);
            let user = attached::without_pastes(&user);
            let assistant = attached::without_pastes(reply);
            if !matches!(scope, CopyScope::Conversation)
                && (visible(&user) != user || visible(&assistant) != assistant)
            {
                return None;
            }
            Some(Exchange {
                user: user.into_owned(),
                assistant: assistant.into_owned(),
            })
        };
        let copy = ThreadCopy::select(self.id(), turns.len(), turns.iter().filter_map(exchange))
            .ok_or("No completed text exchanges are available to copy safely.")?;
        if matches!(scope, CopyScope::Repository(_))
            && turns.last().and_then(exchange).as_ref() != copy.turns.last()
        {
            return Err("Choose a completed reply whose text can be copied safely.".into());
        }
        Ok(copy)
    }
}
