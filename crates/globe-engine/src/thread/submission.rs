//! A prompt on its way to the agent. The worktree check runs in between, and the
//! user can pick another model while it does.
use super::{Message, Thread};
use crate::{
    accounts::Provider,
    history::Delivered,
    models::{Catalog, Model, State},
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
    /// It is the last prompt, which got no whole answer the first time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
    /// The turn that it repeats then. An older build didn't note it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<u32>,
    /// The level the user picked, if any. `effort` is the one that runs.
    chosen: Option<Box<str>>,
    #[serde(flatten)]
    message: Message,
    model: Model,
    effort: Option<String>,
    permissions: Permissions,
    /// What Claude Code had of the user's own setup. It decides which programs run
    /// without a question, so it counts like the permissions.
    #[serde(default)]
    own: Own,
    /// Only a first comparison send needs the exact model behind a provider alias.
    /// Such sends never enter the queue.
    #[serde(skip)]
    comparison: Option<Box<Comparison>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Comparison {
    resolved: String,
    instructions: Option<bool>,
}

/// The current model behind a choice, when its explicit ID and effort can still run.
pub fn comparison_model<'a>(
    catalog: &'a Catalog,
    model: &Model,
    effort: Option<&str>,
) -> Option<&'a str> {
    let (group, entry) = catalog.listed(model)?;
    (model.id.is_some()
        && model.validate().is_ok()
        && group.state == State::Ready
        && catalog.level(model, effort).as_deref() == effort)
        .then_some(entry.resolved.as_str())
}

/// A prompt that still goes to the model, effort and permissions shown when it was submitted.
pub(super) struct Confirmed {
    pub message: Message,
    pub model: Model,
    pub settings: Settings,
}

impl Submission {
    pub fn new(thread: &Thread, catalog: &Catalog, message: Message) -> Self {
        let model = thread.model(catalog);
        let comparison = thread.comparison_pin().and_then(|_| {
            Some(Box::new(Comparison {
                resolved: catalog.find(&model)?.resolved.clone(),
                instructions: thread.instructions,
            }))
        });
        Self {
            leaving: false,
            again: false,
            repeats: None,
            id: None,
            message,
            model,
            comparison,
            chosen: thread.record.effort.as_deref().map(Box::from),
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
            && (self.chosen.as_deref() == thread.record.effort.as_deref()
                || self.effort == thread.level(catalog))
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
        if thread.comparison_pin().is_some() {
            let captured = self.comparison.as_ref()?;
            let resolved = comparison_model(catalog, &self.model, self.effort.as_deref())?;
            if self.permissions != Permissions::Manual
                || captured.resolved != resolved
                || captured.instructions != thread.instructions
            {
                return None;
            }
        }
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
