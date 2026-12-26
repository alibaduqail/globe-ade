//! Which model and effort the next prompt goes to.
use super::{Refusal, Thread, counted};
use crate::{
    accounts::Provider,
    models::{Catalog, Model},
};
use globe_core::{claude, runtime::Permissions, session::ItemContent, usage::Context};

impl Thread {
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
        // Codex has no such thing, and must not look as if it did.
        if model.provider == Provider::Codex && self.record.permissions == Permissions::Plan {
            self.record.permissions = Permissions::Manual;
        }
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
        let goes_on = last.session.is_some() && last.model.same_provider(self.choice());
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
        self.agent = None;
        self.clear_error();
        self.lost = false;
        self.save();
        Ok(())
    }

    /// The last exchange, as text for a session that will not have heard it.
    pub fn handoff(&self) -> Option<String> {
        let (&index, source) = self.record.sources.last_key_value()?;
        if self.busy() || (source.session.is_some() && source.model.same_provider(self.choice())) {
            return None;
        }
        // A summary was for the session that is left behind.
        let turns = self.record.session.turns().get(..=index)?;
        let last = turns
            .iter()
            .rfind(|turn| !turn.prompt.as_deref().is_some_and(claude::shortens))
            .or(turns.last())?;
        let mut context = String::from("Context from the previous conversation:\n");
        if let Some(prompt) = &last.prompt {
            context.push_str("Request: ");
            context.push_str(prompt);
            context.push('\n');
        }
        if !last.pictures.is_empty() {
            let pictures = counted(last.pictures.len());
            context.push_str(&format!("(It came with {pictures}, not included here.)\n"));
        }
        for item in &last.items {
            if let ItemContent::Text(reply) = &item.content {
                context.push_str(reply);
                context.push('\n');
            }
        }
        if context.len() > 8192 {
            context.truncate(context.floor_char_boundary(8192));
            context.push_str("… [truncated]\n");
        }
        context.push('\n');
        Some(context)
    }
}
