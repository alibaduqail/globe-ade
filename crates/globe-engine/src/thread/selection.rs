//! Which model and effort the next prompt goes to.
mod handoff;

use super::{Message, Refusal, Thread};
use crate::{
    accounts::Provider,
    models::{Catalog, Model},
};
use globe_core::runtime::{Preamble, acp};
use globe_core::usage::Context;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Transfer {
    pub restart: bool,
    pub history: Option<Preamble>,
}

impl Thread {
    pub(crate) fn acp_images(&self) -> Option<bool> {
        self.agent.as_ref()?.runtime.as_ref()?.acp_images()
    }

    pub fn acp_commands(&self, model: &Model) -> Option<Arc<acp::Commands>> {
        let agent = self.agent.as_ref()?;
        if model.provider != Provider::Acp || !agent.model.same_provider(model) {
            return None;
        }
        agent
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.acp_commands())
            .or_else(|| agent.mirrored_commands.clone())
    }

    /// The saved choice, which may leave the model to the provider. See [`Self::model`].
    pub fn choice(&self) -> &Model {
        self.record.model.as_ref().unwrap_or(&self.default_model)
    }

    /// The model the next prompt goes to.
    pub fn model(&self, catalog: &Catalog) -> Model {
        self.resolve(catalog, self.choice())
    }

    /// A thread that never named a model stays on the one that answered last.
    pub fn resolve(&self, catalog: &Catalog, choice: &Model) -> Model {
        if choice.id.is_none()
            && let Some(last) = self.record.sources.values().next_back()
            && last.external_author.is_none()
            && last.model.same_provider(choice)
            && let Some(model) = catalog.running(choice, &last.resolved)
        {
            return model;
        }
        catalog.settle(choice)
    }

    /// The effort the next prompt runs at.
    pub fn level(&self, catalog: &Catalog) -> Option<String> {
        catalog.level(&self.model(catalog), self.record.effort.as_deref())
    }

    /// The model of the running agent, or else the one chosen.
    pub fn active_choice(&self) -> &Model {
        self.agent
            .as_ref()
            .map_or_else(|| self.choice(), |a| &a.model)
    }

    pub fn active_provider(&self) -> Provider {
        self.active_choice().provider
    }

    /// The space's default model. Returns whether it is a new one.
    pub fn set_default(&mut self, default: Model) -> bool {
        let new = self.default_model != default;
        if new {
            self.default_model = default;
            self.fit_provider_modes();
        }
        new
    }

    /// Whether the project's own instructions reach the agent, if the user has said.
    pub fn instructions(&self) -> Option<bool> {
        self.instructions
    }

    /// The space's answer, which counts from the next prompt, or with Codex for a new
    /// thread. Returns whether it is another one.
    pub fn set_instructions(&mut self, answer: Option<bool>) -> bool {
        std::mem::replace(&mut self.instructions, answer) != answer
    }

    pub fn set_model(&mut self, catalog: &Catalog, model: Model) {
        let old = self.model(catalog);
        self.record.model = Some(model.clone());
        if model != old {
            self.record.queue.paused = true;
        }
        self.fit_provider_modes();
        self.selected();
    }

    pub fn set_effort(&mut self, level: String) {
        self.record.effort = Some(level);
        self.selected();
    }

    /// Goes back to the model's own level.
    pub(crate) fn clear_effort(&mut self) {
        self.record.effort = None;
        self.selected();
    }

    fn selected(&mut self) {
        self.clear_error();
        self.save();
        self.changed();
    }

    /// How full the session is that the next prompt goes to. A session that is new
    /// to the provider holds nothing yet.
    pub fn context(&self) -> Option<&Context> {
        let last = self.record.sources.values().next_back()?;
        let goes_on = last.external_author.is_none()
            && last.session.is_some()
            && last.model.same_provider(self.choice());
        self.record
            .session
            .context()
            .filter(|_| goes_on && !self.lost)
    }

    /// Forgets the provider session of the turn at `index`, if it is still the last one.
    pub fn start_fresh(&mut self, index: usize) -> Result<(), Refusal> {
        if self.at_work() {
            return Err(Refusal::Busy);
        }
        if self.record.sources.last_key_value().map(|(i, _)| *i) != Some(index) {
            return Err(Refusal::Outdated);
        }
        if let Some(source) = self.record.sources.get_mut(&index) {
            source.session = None;
        }
        self.record.fork = None;
        self.agent = None;
        self.clear_error();
        self.lost = false;
        self.save();
        Ok(())
    }

    pub fn shares_history(&self) -> bool {
        !self.record.history_off && self.record.board_agent().is_none()
    }

    /// The provider has reported how full the session is. Show recovery before Send.
    pub fn needs_fresh_context(&self) -> bool {
        let record = &self.record;
        self.context().is_some()
            && !handoff::command(&record.draft)
            && handoff::room(
                record,
                self.choice(),
                record.resume(self.choice()).as_ref(),
                &record.draft,
                &record.draft_pictures,
            )
            .is_ok_and(|room| room.restart)
    }

    /// Enable or disable automatic transfer for this conversation only, while
    /// the last source the user reviewed is still current.
    pub fn set_history(&mut self, index: usize, enabled: bool) -> Result<(), Refusal> {
        if !self.record.opened() || self.record.board_agent().is_some() {
            return Err(Refusal::NotOpen);
        }
        if self.at_work() {
            return Err(Refusal::Busy);
        }
        if self.record.sources.last_key_value().map(|(i, _)| *i) != Some(index) {
            return Err(Refusal::Outdated);
        }
        if self.shares_history() != enabled && !self.record.queue.is_empty() {
            self.record.queue.paused = true;
        }
        self.record.history_off = !enabled;
        self.save();
        self.changed();
        Ok(())
    }

    /// Why adding history is unavailable for this prompt.
    pub fn handoff_blocked(&self) -> Option<&'static str> {
        if self.record.board_agent().is_some() {
            return Some("Previous messages won’t transfer.");
        }
        handoff::blocked(&self.record.draft)
    }

    /// An editable excerpt is available without granting a provider or its
    /// tools access to the transcript. Only the composer calls this path.
    pub fn handoff(&self) -> Option<String> {
        if self.at_work() || self.handoff_blocked().is_some() {
            return None;
        }
        if !self.shares_history() {
            if self.record.resume(self.choice()).is_some()
                && (self.lost || !self.record.forgets() && !self.needs_fresh_context())
            {
                return None;
            }
            return handoff::last_exchange(&self.record);
        }
        self.transfer(self.choice(), &self.record.draft_message(), None)
            .ok()?
            .history
            .map(|context| context.to_string())
    }

    pub(super) fn transfer(
        &self,
        model: &Model,
        prompt: &Message,
        repeats: Option<u32>,
    ) -> Result<Transfer, String> {
        let record = &self.record;
        let side = record
            .side_context()
            .filter(|_| record.unsent() && self.shares_history());
        if record.board_agent().is_some()
            || (side.is_none() && handoff::command(&prompt.text))
            || side.is_some_and(|side| {
                globe_core::goals::Command::parse(&prompt.text, !prompt.pictures.is_empty())
                    .is_some()
                    || prompt.text.contains(&side.context)
            })
        {
            return Ok(Transfer::default());
        }
        let resume = record.resume(model);
        let room = handoff::room(
            record,
            model,
            resume.as_ref(),
            &prompt.text,
            &prompt.pictures,
        )?;
        let mut transfer = Transfer {
            restart: room.restart,
            history: None,
        };
        if let Some(side) = side {
            if handoff::encoded(&side.context) > room.remaining {
                return Err("Shorten the question or remove attachments to leave room for the side chat context.".into());
            }
            transfer.history = Some(Preamble::Brief(side.context.clone()));
            return Ok(transfer);
        }
        let Some((&last, _)) = record.sources.last_key_value() else {
            return Ok(transfer);
        };
        if !self.shares_history()
            || handoff::blocked(&prompt.text).is_some()
            || self.lost && resume.is_some()
        {
            return Ok(transfer);
        }
        let first = if resume.is_none() || room.restart {
            0
        } else if record.forgets()
            && let Some(fork) = &record.fork
        {
            fork.known
        } else {
            return Ok(transfer);
        };
        transfer.history = handoff::history(record, first..=last, prompt, repeats, room.remaining);
        Ok(transfer)
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, Model, Thread};
    use crate::history::{Record, Source};

    #[test]
    fn manual_insert_does_not_enable_automatic_transfer_or_agent_reads() {
        use crate::{
            accounts::Provider,
            thread::{Action, Refusal},
        };
        let mut record = Record::new("/project".into());
        for (index, (prompt, reply)) in [
            ("Earlier secret", "Private answer"),
            (
                "Latest question @/private/pasted/pasted-42.txt",
                "Recent answer",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            record.session.import_exchange(prompt.into(), reply.into());
            record.sources.insert(index, Source::default());
        }
        let mut thread = Thread::new(
            record,
            None,
            Model {
                provider: Provider::Codex,
                ..Model::default()
            },
        );
        let catalog = Catalog::loading();
        thread.keep_draft("Follow up");
        let automatic = |thread: &Thread| {
            thread
                .transfer(thread.choice(), &thread.record().draft_message(), None)
                .unwrap()
                .history
        };
        assert!(!thread.shares_history());
        assert!(automatic(&thread).is_none());
        assert!(thread.read_handoff(1, 0).is_err());
        assert!(thread.portable_copy().is_err());
        let prefix = thread.handoff().unwrap();
        assert!(prefix.contains("Latest question") && prefix.contains("Recent answer"));
        assert!(!prefix.contains("Earlier secret") && !prefix.contains("Private answer"));
        assert!(!prefix.contains("/private/"));
        assert_eq!(thread.record().draft, "Follow up");
        thread.keep_draft(format!("{prefix}Follow up"));
        assert!(thread.handoff().is_none());
        assert!(automatic(&thread).is_none());
        assert!(!thread.shares_history());
        let opt_in = |index| Action::SetHistory {
            index,
            enabled: true,
        };
        assert_eq!(thread.perform(&catalog, opt_in(0)), Err(Refusal::Outdated));
        assert!(!thread.shares_history());
        thread.perform(&catalog, opt_in(1)).unwrap();
        assert!(
            automatic(&thread).is_none(),
            "never attach a second copy to edited text"
        );
        thread.keep_draft("Follow up");
        assert!(
            automatic(&thread)
                .unwrap()
                .to_string()
                .contains("Earlier secret")
        );
        assert!(thread.read_handoff(1, 0).is_ok());
    }

    #[test]
    fn a_second_handoff_keeps_the_latest_exchange_without_quoting_the_first() {
        let mut record = Record::new("/project".into());
        record
            .session
            .import_exchange("Earlier question".into(), "古".repeat(8_192));
        record.sources.insert(0, Source::default());
        let mut thread = Thread::new(record, None, Model::default());
        let first = thread.handoff().unwrap();
        assert!(first.contains("Earlier question"));
        let prompt = format!("{first}Follow up {} end of request", "🧪".repeat(4_096));
        let reply = format!("Latest answer {} final result", "界".repeat(4_096));
        thread.record.session.import_exchange(prompt, reply);
        thread.record.sources.insert(1, Source::default());
        let next = thread.handoff().unwrap();
        for expected in [
            "Follow up",
            "end of request",
            "Latest answer",
            "final result",
        ] {
            assert!(next.contains(expected), "missing {expected}");
        }
        assert!(!next.contains("Earlier question") && !next.contains('古'));
        assert!(first.len() <= 8_192 && next.len() <= 8_192);
    }

    #[test]
    fn a_handoff_recognizes_a_truncated_excerpt_from_before_the_end_marker() {
        let mut record = Record::new("/project".into());
        let mut prompt = String::from("Context from the previous conversation:\nRequest: ");
        prompt.push_str(&"x".repeat(8_192 - prompt.len()));
        prompt.push_str("… [truncated]\n\nLatest request");
        record
            .session
            .import_exchange(prompt, "Latest reply".into());
        record.sources.insert(0, Source::default());
        let handoff = Thread::new(record, None, Model::default())
            .handoff()
            .unwrap();
        assert!(handoff.contains("Request: Latest request") && handoff.contains("Latest reply"));
        assert!(!handoff.contains("xxxx"));
    }

    #[test]
    fn a_handoff_credits_an_external_author_without_selecting_its_model() {
        let catalog = Catalog::sample();
        let mut record = Record::new("/project".into());
        record
            .session
            .import_exchange("Question".into(), "Answer".into());
        record.sources.insert(
            0,
            Source {
                external_author: Some("Imported agent".into()),
                resolved: "claude-opus-5-6".into(),
                ..Source::default()
            },
        );
        let thread = Thread::new(record, None, Model::default());
        assert_eq!(thread.model(&catalog), catalog.settle(&Model::default()));
        assert!(thread.handoff().unwrap().contains("Imported agent"));
    }
}
