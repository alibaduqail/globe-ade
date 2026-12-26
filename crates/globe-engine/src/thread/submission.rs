//! A prompt on its way to the agent. The worktree check runs in between, and the
//! user can pick another model while it does.
use super::{Message, Thread};
use crate::{
    accounts::Provider,
    history::Delivered,
    models::{Catalog, Model},
};
use globe_core::runtime::{Own, Permissions, Settings};
use serde::{Deserialize, Serialize};

/// The fields stay private to this file: [`Submission::confirm`] is the only way
/// to get the prompt out for sending. A queued one is saved with its thread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Submission {
    /// It was on its way when this was saved. Read back, that means nobody
    /// knows whether the agent got it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub leaving: bool,
    /// The change id of a remote client's prompt, until it is on record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<(String, Delivered)>,
    /// Tells it from every other prompt, also from one with the same words.
    /// Files from before it was kept get one as they are read.
    #[serde(default = "new_name")]
    pub name: String,
    /// It is the last prompt, which got no whole answer the first time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
    /// The turn that it repeats then. An older build didn't note it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<u32>,
    /// The level the user picked, if any. `effort` is the one that runs.
    chosen: Option<String>,
    #[serde(flatten)]
    message: Message,
    model: Model,
    effort: Option<String>,
    permissions: Permissions,
    /// What Claude Code had of the user's own setup. It decides which programs run
    /// without a question, so it counts like the permissions.
    #[serde(default)]
    own: Own,
}

fn new_name() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// A prompt that still goes to the model, effort and permissions shown when it was submitted.
pub(super) struct Confirmed {
    pub message: Message,
    pub model: Model,
    pub settings: Settings,
}

impl Submission {
    pub fn new(thread: &Thread, catalog: &Catalog, message: Message) -> Self {
        Self {
            leaving: false,
            again: false,
            repeats: None,
            id: None,
            name: new_name(),
            message,
            model: thread.model(catalog),
            chosen: thread.record.effort.clone(),
            effort: thread.level(catalog),
            permissions: thread.record.permissions,
            own: catalog.own(),
        }
    }

    pub fn entry(&self) -> (Option<&str>, &Message) {
        (self.id.as_ref().map(|(id, _)| id.as_str()), &self.message)
    }

    /// The first line with words in it, for the queue.
    pub fn preview(&self) -> &str {
        let mut lines = self.message.text.lines().map(str::trim);
        lines.find(|line| !line.is_empty()).unwrap_or_default()
    }

    pub fn is(&self, message: &Message) -> bool {
        self.message == *message
    }

    // The choice alone can match, so a prompt sent before the model lists loaded still goes out.
    pub fn matches(&self, thread: &Thread, catalog: &Catalog) -> bool {
        (self.model == *thread.choice() || self.model == thread.model(catalog))
            && (self.chosen == thread.record.effort || self.effort == thread.level(catalog))
            && self.permissions == thread.record.permissions
            && (self.own == catalog.own() || self.model.provider == Provider::Codex)
    }

    pub(super) fn permissions(&self) -> Permissions {
        self.permissions
    }

    /// Changes the permissions along with those of the thread.
    pub(super) fn go_on(&mut self, change: impl Fn(&mut Permissions)) {
        change(&mut self.permissions);
    }

    pub(super) fn confirm(self, thread: &Thread, catalog: &Catalog) -> Option<Confirmed> {
        self.matches(thread, catalog).then_some(Confirmed {
            message: self.message,
            settings: Settings {
                model: self.model.id.clone(),
                effort: self.effort,
                permissions: self.permissions,
                instructions: thread.instructions == Some(true),
                own: match self.model.provider {
                    Provider::Claude => self.own,
                    Provider::Codex => Own::default(),
                },
                pasted: thread.pasted_folder(),
            },
            model: self.model,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Record;

    #[test]
    #[allow(clippy::unwrap_used, clippy::disallowed_methods)]
    fn a_prompt_saved_before_prompts_had_names_gets_one() {
        let thread = Thread::new(Record::new("/nowhere".into()), None, Model::default());
        let next = Submission::new(&thread, &Catalog::loading(), "Next.".into());
        let mut old = serde_json::to_value(&next).unwrap();
        old.as_object_mut().unwrap().remove("name").unwrap();
        let read: Submission = serde_json::from_value(old).unwrap();
        assert!(!read.name.is_empty() && read.name != next.name);
        assert_eq!(read.message, next.message);
    }
}
