//! Which model and effort the next prompt goes to.
use super::{Refusal, Thread, counted};
use crate::{
    accounts::Provider,
    models::{Catalog, Model},
};
use globe_core::{claude, session::ItemContent, usage::Context};

const START: &str = "Context from the previous conversation:\n";
const END: &str = "\n[End of previous conversation]\n\n";
const HANDOFF_BYTES: usize = 8_192;

// A previous switch put its own excerpt before the user's request.
fn request(prompt: &str) -> &str {
    let Some(history) = prompt.strip_prefix(START) else {
        return prompt;
    };
    if let Some((_, request)) = history.rsplit_once(END) {
        return request;
    }
    // Earlier versions marked the end only when they cut at the 8 KiB UTF-8 boundary.
    if let Some((quoted, request)) = prompt.rsplit_once("… [truncated]\n\n")
        && (HANDOFF_BYTES - 3..=HANDOFF_BYTES).contains(&quoted.len())
    {
        return request;
    }
    prompt
}

fn excerpt(context: &mut String, text: &str, bytes: usize) {
    if text.len() <= bytes {
        context.push_str(text);
        return;
    }
    const CUT: &str = "\n… [truncated]\n";
    let half = (bytes - CUT.len()) / 2;
    context.push_str(&text[..text.floor_char_boundary(half)]);
    context.push_str(CUT);
    context.push_str(&text[text.ceil_char_boundary(text.len() - half)..]);
}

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
            self.drop_what_codex_lacks();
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
        self.drop_what_codex_lacks();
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

    /// The last exchange, as text for a session that will not have heard it.
    pub fn handoff(&self) -> Option<String> {
        let (&index, _) = self.record.sources.last_key_value()?;
        let goes_on = self.record.resume(self.choice()).is_some();
        if self.busy() || goes_on && (self.lost || !self.record.forgets()) {
            return None;
        }
        // A summary was for the session that is left behind.
        let turns = self.record.session.turns().get(..=index)?;
        let index = turns
            .iter()
            .rposition(|turn| !turn.prompt.as_deref().is_some_and(claude::shortens))
            .unwrap_or(index);
        let last = turns.get(index)?;
        let request = request(last.prompt.as_deref().unwrap_or_default());
        let mut context = String::from(START);
        let mut between = String::new();
        if !request.is_empty() {
            context.push_str("Request: ");
            between.push('\n');
        }
        if !last.pictures.is_empty() {
            let pictures = counted(last.pictures.len());
            between.push_str(&format!("(It came with {pictures}, not included here.)\n"));
        }
        if let Some(author) = self
            .record
            .sources
            .get(&index)
            .and_then(|s| s.external_author.as_deref())
        {
            between.push_str(&format!("Reply from {author:.160}:\n"));
        }
        let reply = last
            .items
            .iter()
            .filter_map(|item| match &item.content {
                ItemContent::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        // Share the budget, letting either side use the other's spare room.
        let bytes = HANDOFF_BYTES - context.len() - between.len() - END.len();
        let reserve = reply.len().min(bytes / 2);
        excerpt(&mut context, request, bytes - reserve);
        context.push_str(&between);
        let remaining = HANDOFF_BYTES - context.len() - END.len();
        excerpt(&mut context, &reply, remaining);
        context.push_str(END);
        Some(context)
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, Model, Thread};
    use crate::history::{Record, Source};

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
