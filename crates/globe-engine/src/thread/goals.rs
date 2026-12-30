use super::{Message, Refusal, Thread};
use crate::{accounts::Provider, models::Catalog};
use globe_core::goals::{Command, Goal, Support};

impl Thread {
    pub fn goal_support(&self, catalog: &Catalog) -> Option<Support> {
        if self.record.board_agent().is_some() {
            return None;
        }
        let model = self.model(catalog);
        match model.provider {
            Provider::Claude => Some(Support::Claude),
            Provider::Codex => Some(Support::Codex),
            Provider::Acp => catalog
                .command_for(&model)
                .filter(|agent| agent.native_opencode())
                .map(|_| Support::OpenCode),
        }
    }

    fn current_session(&self) -> Option<&super::Session> {
        let source = self.record.sources.values().next_back()?;
        let session = self.record.session.info()?;
        if self.lost
            || source.external_author.is_some()
            || source.session.as_ref() != Some(&session.id)
            || !source.model.same_provider(self.choice())
        {
            return None;
        }
        Some(&self.record.session)
    }

    pub fn goal(&self) -> Option<&Goal> {
        self.current_session()?.goal()
    }

    pub fn suggestion(&self) -> Option<&str> {
        let candidate = self.suggestion.as_deref()?;
        let turn = self.current_session()?.turns().last()?;
        if self.busy()
            || !self.record.queue.is_empty()
            || self.record.board_agent().is_some()
            || self.record.delegation().is_some()
            || self.record.side_chat().is_some()
            || !matches!(
                turn.state,
                super::TurnState::Finished(super::Outcome::Completed)
            )
        {
            return None;
        }
        globe_core::runtime::suggestions::offer(
            candidate,
            turn.prompt.as_deref()?,
            !turn.pictures.is_empty(),
        )
    }

    pub(super) fn goal_command<'a>(
        &mut self,
        catalog: &Catalog,
        message: &'a Message,
    ) -> Result<Option<Command<'a>>, Refusal> {
        let Some(command) = Command::parse(&message.text, !message.pictures.is_empty()) else {
            return Ok(None);
        };
        self.goal_support(catalog)
            .ok_or("This agent does not support native goals.")
            .and_then(|support| support.command(command))
            .map(Some)
            .map_err(|reason| {
                self.report(reason.to_owned());
                self.changed();
                Refusal::Failed(reason.to_owned())
            })
    }
}
