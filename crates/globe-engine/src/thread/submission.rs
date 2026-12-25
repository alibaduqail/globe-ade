//! A prompt on its way to the agent. The worktree check runs in between, and the
//! user can pick another model while it does.
use super::Thread;
use crate::{
    history::Delivered,
    models::{Catalog, Model},
};
use globe_core::runtime::{Permissions, Settings};
use serde::{Deserialize, Serialize};

/// What the draft is while a prompt from it is on its way: the prompt, then what
/// was typed since. A crash or a failure before the agent has it loses neither.
pub fn unsent(prompt: &str, typed: &str) -> String {
    match typed.is_empty() {
        true => prompt.to_owned(),
        false => format!("{prompt}\n\n{typed}"),
    }
}

/// The part that names a thread and its branch, up to the first empty line. What
/// is typed behind a prompt on its way changes neither.
pub(crate) fn opening(text: &str) -> &str {
    let text = text.trim_start();
    text.split_once("\n\n").map_or(text, |(opening, _)| opening)
}

/// What was typed since, once the agent has the prompt. The reverse of [`unsent`].
pub(super) fn typed_since<'a>(prompt: &str, draft: &'a str) -> Option<&'a str> {
    let rest = draft.strip_prefix(prompt)?;
    if rest.is_empty() {
        return Some(rest);
    }
    rest.strip_prefix("\n\n")
}

/// The fields stay private to this file: [`Submission::confirm`] is the only way
/// to get the prompt out for sending. A queued one is saved with its thread.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Submission {
    /// The change id of a remote client's prompt, until it is on record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<(String, Delivered)>,
    /// The level the user picked, if any. `effort` is the one that runs.
    chosen: Option<String>,
    text: String,
    model: Model,
    effort: Option<String>,
    permissions: Permissions,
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
            id: None,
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

    /// The first line with words in it, for the queue.
    pub fn preview(&self) -> &str {
        let mut lines = self.text.lines().map(str::trim);
        lines.find(|line| !line.is_empty()).unwrap_or_default()
    }

    pub fn is(&self, text: &str) -> bool {
        self.text == text
    }

    // The choice alone can match, so a prompt sent before the model lists loaded still goes out.
    pub fn matches(&self, thread: &Thread, catalog: &Catalog) -> bool {
        (self.model == *thread.choice() || self.model == thread.model(catalog))
            && (self.chosen == thread.record.effort || self.effort == thread.level(catalog))
            && self.permissions == thread.record.permissions
    }

    pub fn confirm(self, thread: &Thread, catalog: &Catalog) -> Option<Confirmed> {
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
