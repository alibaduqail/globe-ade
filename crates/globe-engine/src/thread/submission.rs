//! A prompt on its way to the agent. The worktree check runs in between, and the
//! user can pick another model while it does.
use super::Thread;
use crate::{
    history::Delivered,
    models::{Catalog, Model},
};
use globe_core::runtime::{Permissions, Settings};
use serde::{Deserialize, Serialize};

/// The fields stay private to this file: [`Submission::confirm`] is the only way
/// to get the prompt out for sending.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Submission {
    /// It was on its way when this was saved. Read back, that means nobody
    /// knows whether the agent got it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub leaving: bool,
    /// The change id of a remote client's prompt, until it is on record.
    pub id: Option<(String, Delivered)>,
    /// Tells it from every other prompt, also from one with the same words.
    /// Files from before it was kept get one as they are read.
    #[serde(default = "new_name")]
    pub name: String,
    /// The level the user picked, if any. `effort` is the one that runs.
    chosen: Option<String>,
    text: String,
    model: Model,
    effort: Option<String>,
    permissions: Permissions,
}

fn new_name() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// A prompt that still goes to the model, effort and permissions shown when it was submitted.
pub(super) struct Confirmed {
    pub text: String,
    pub model: Model,
    pub settings: Settings,
}

impl Submission {
    pub fn new(thread: &Thread, catalog: &Catalog, text: String) -> Self {
        Self {
            leaving: false,
            id: None,
            name: new_name(),
            text,
            model: thread.model(catalog),
            chosen: thread.record.effort.clone(),
            effort: thread.level(catalog),
            permissions: thread.record.permissions,
        }
    }

    pub fn entry(&self) -> (Option<&str>, &str) {
        (self.id.as_ref().map(|(id, _)| id.as_str()), &self.text)
    }

    /// The first line, for the queue.
    pub fn preview(&self) -> &str {
        self.text.lines().next().unwrap_or_default()
    }

    pub fn is(&self, text: &str) -> bool {
        self.text == text
    }

    /// Gives the text back to the composer, where the user can see what it goes to.
    pub fn into_draft(self) -> String {
        self.text
    }

    // The choice alone can match, so a prompt sent before the model lists loaded still goes out.
    pub fn matches(&self, thread: &Thread, catalog: &Catalog) -> bool {
        (self.model == *thread.choice() || self.model == thread.model(catalog))
            && (self.chosen == thread.record.effort || self.effort == thread.level(catalog))
            && self.permissions == thread.record.permissions
    }

    pub(super) fn confirm(self, thread: &Thread, catalog: &Catalog) -> Option<Confirmed> {
        self.matches(thread, catalog).then_some(Confirmed {
            text: self.text,
            settings: Settings {
                model: self.model.id.clone(),
                effort: self.effort,
                permissions: self.permissions,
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
        let next = Submission::new(&thread, &Catalog::default(), "Next.".into());
        let mut old = serde_json::to_value(&next).unwrap();
        old.as_object_mut().unwrap().remove("name").unwrap();
        let read: Submission = serde_json::from_value(old).unwrap();
        assert!(!read.name.is_empty() && read.name != next.name);
        assert_eq!(read.text, next.text);
    }
}
