//! A prompt on its way to the agent. The worktree check runs in between, and the
//! user can pick another model while it does.
use super::{Message, Refusal, Thread, WorkspaceChoice};
use crate::{
    accounts::Provider,
    engine::SupervisedId,
    history::{Delivered, Record},
    models::{Catalog, Model, State},
};
use globe_core::{
    git::Pin,
    runtime::{InteractionMode, Own, Permissions, Settings},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The composer as reviewed before opening the palette or leaving this thread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IdlePrompt {
    thread: String,
    turns: usize,
    branch: Option<String>,
    base: Option<String>,
    submission: Submission,
}

impl IdlePrompt {
    pub fn starts_thread(&self) -> bool {
        self.turns == 0
    }

    pub fn message(&self) -> &Message {
        &self.submission.message
    }

    /// Carry choices only. The new thread has no grants, session, checkout or attachments.
    pub fn next_draft(&self, project: PathBuf, current_base: Option<String>) -> Record {
        let prompt = &self.submission;
        let mut record = match (prompt.workspace_choice, &self.base) {
            (WorkspaceChoice::NewWorktree, Some(base)) => {
                let base = if base == "HEAD" && self.branch.is_none() {
                    current_base.as_ref().unwrap_or(base)
                } else {
                    base
                };
                Record::new_worktree(project, base.clone())
            }
            (choice, _) => Record::new_in_workspace(project, choice),
        };
        record.model = Some(prompt.model.clone());
        record.effort.clone_from(&prompt.chosen);
        record.interaction = if prompt.permissions == Permissions::Plan {
            InteractionMode::Plan
        } else {
            prompt.interaction
        };
        record
    }
}

impl Thread {
    pub fn idle_prompt(&self, catalog: &Catalog) -> Option<IdlePrompt> {
        let record = self.record();
        if record.board_agent().is_some()
            || self.comparison_pin().is_some()
            || !self.open()
            || !record.opened()
            || self.held()
            || self.at_work()
            || self.can_queue()
            || !self.queue().is_empty()
            || self.goes_on_ms().is_some()
            || (self.can_branch() && self.awaits_commit())
            || !record.has_draft()
        {
            return None;
        }
        let base = record
            .worktree_base()
            .or_else(|| record.worktree()?.base.as_deref())
            .or_else(|| self.repository().then_some("HEAD"));
        Some(IdlePrompt {
            thread: record.id.clone(),
            turns: record.turn_count(),
            branch: self.branch_name().map(str::to_owned),
            base: base.map(str::to_owned),
            submission: Submission::new(self, catalog, record.draft_message()),
        })
    }

    pub(super) fn submit_idle(
        &mut self,
        catalog: &Catalog,
        prompt: IdlePrompt,
    ) -> Result<(), Refusal> {
        // Recheck under the same lock as submit, including on a linked host.
        if self.idle_prompt(catalog).as_ref() != Some(&prompt) {
            return Err(Refusal::Outdated);
        }
        self.submit_as(catalog, prompt.submission.message, None)
    }
}

/// The fields stay private to this file: [`Submission::confirm`] is the only way
/// to get the prompt out for sending. A queued one is saved with its thread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Submission {
    /// Never persisted, inherited by a queue, or accepted from another client.
    #[serde(skip)]
    pub(super) direct: bool,
    /// It was on its way when this was saved. Read back, that means nobody
    /// knows whether the agent got it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub leaving: bool,
    /// The change id of a remote client's prompt, until it is on record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<(String, Delivered)>,
    /// Connect calls this stable queue entry ID "name". It is separate from the delivery ID.
    #[serde(default, alias = "name", skip_serializing_if = "String::is_empty")]
    pub(super) queued_run: String,
    /// Supplied only by a live board dispatch, never by a saved queue or client.
    #[serde(skip)]
    pub(super) brief: Option<String>,
    /// Only on the copy awaiting a save. A failed steer must never start a turn.
    #[serde(skip)]
    pub(super) steer_to: Option<String>,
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
    #[serde(default)]
    workspace_choice: WorkspaceChoice,
    model: Model,
    effort: Option<String>,
    permissions: Permissions,
    #[serde(default)]
    interaction: InteractionMode,
    /// A queued or reviewed prompt cannot acquire consent that was given later.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    history_enabled: bool,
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
    pin: Pin,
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
    (model.provider != Provider::Acp
        && model.id.is_some()
        && catalog.check_policy(model).is_ok()
        && model.validate().is_ok()
        && group.state == State::Ready
        && catalog.level(model, effort).as_deref() == effort)
        .then_some(entry.resolved.as_str())
}

/// A prompt confirmed for the same workspace and agent settings as when it was submitted.
pub(super) struct Confirmed {
    pub message: Message,
    pub model: Model,
    pub settings: Settings,
    pub brief: Option<String>,
}

impl Submission {
    pub fn new(thread: &Thread, catalog: &Catalog, message: Message) -> Self {
        let model = thread.model(catalog);
        let comparison = thread.comparison_pin().and_then(|pin| {
            Some(Box::new(Comparison {
                pin: pin.clone(),
                resolved: catalog.find(&model)?.resolved.clone(),
                instructions: thread.instructions,
            }))
        });
        Self {
            direct: false,
            leaving: false,
            again: false,
            repeats: None,
            id: None,
            queued_run: String::new(),
            brief: None,
            steer_to: None,
            message,
            workspace_choice: thread.workspace_choice(),
            model,
            comparison,
            chosen: thread.record.effort.clone(),
            effort: thread.level(catalog),
            permissions: thread.record.permissions,
            interaction: thread.record.interaction,
            history_enabled: thread.shares_history(),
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

    pub(super) fn supervised_queue(&self) -> bool {
        self.id
            .as_ref()
            .is_some_and(|(id, asked)| SupervisedId::queued(id, *asked))
    }

    pub(super) fn paired_acp(&self) -> bool {
        self.model.provider == Provider::Acp && self.supervised_queue()
    }

    // The choice alone can match, so a prompt sent before the model lists loaded still goes out.
    pub fn matches(&self, thread: &Thread, catalog: &Catalog) -> bool {
        (self.model.provider != Provider::Acp || catalog.command_for(&self.model).is_some())
            && self.workspace_choice == thread.workspace_choice()
            && (self.model == *thread.choice() || self.model == thread.model(catalog))
            && (self.chosen == thread.record.effort || self.effort == thread.level(catalog))
            && self.permissions == thread.record.permissions
            && self.interaction == thread.record.interaction
            && self.history_enabled == thread.shares_history()
            && (self.own == catalog.own() || self.model.provider != Provider::Claude)
            && (!self.supervised_queue()
                || thread.supervised()
                || (self.model == *thread.choice()
                    && thread.shared_acp_queue(catalog)
                    && (thread.acp_images() != Some(false)
                        || self.message.pictures.iter().all(|p| p.document.is_some()))))
    }

    pub(super) fn permissions(&self) -> Permissions {
        self.permissions
    }

    /// Changes the permissions along with those of the thread.
    pub(super) fn go_on(&mut self, change: impl Fn(&mut Permissions)) {
        change(&mut self.permissions);
    }

    pub(super) fn confirm(self, thread: &Thread, catalog: &Catalog) -> Option<Confirmed> {
        if self.comparison.as_ref().map(|capture| &capture.pin) != thread.comparison_pin() {
            return None;
        }
        if let Some(captured) = &self.comparison {
            let resolved = comparison_model(catalog, &self.model, self.effort.as_deref())?;
            if self.permissions != Permissions::Manual
                || self.interaction != InteractionMode::Default
                || self.workspace_choice != WorkspaceChoice::NewWorktree
                || captured.resolved != resolved
                || captured.instructions != thread.instructions
            {
                return None;
            }
        }
        // The delivery now owns the ID. A session grant acquired during the
        // queue or workspace check must not apply to a supervised follow-up.
        if thread
            .flight
            .as_ref()
            .is_some_and(|flight| SupervisedId::from_delivery(&flight.id).is_some())
            && !thread.direct_supervised(catalog)
        {
            return None;
        }
        let board = thread.record().board_agent().is_some();
        if board != self.brief.is_some()
            || (board && (!thread.supervised() || self.interaction != InteractionMode::Default))
        {
            return None;
        }
        self.matches(thread, catalog).then_some(Confirmed {
            brief: self.brief,
            message: self.message,
            settings: Settings {
                model: self.model.id.clone(),
                effort: self.effort,
                permissions: self.permissions,
                interaction: self.interaction,
                instructions: thread.instructions == Some(true),
                own: match self.model.provider {
                    _ if board => Own::Nothing,
                    Provider::Claude => self.own,
                    Provider::Codex | Provider::Acp => Own::default(),
                },
                pasted: thread.pasted_folder(),
                bridge: None,
                tools: None,
                credentials: None,
                repositories: Default::default(),
                config_home: None,
                prompt_suggestions: false,
            },
            model: self.model,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Catalog, Delivered, InteractionMode, Model, Permissions, Pin, Provider, Record, Refusal,
        Submission, Thread, WorkspaceChoice,
    };
    use crate::thread::{Action, Effect};
    use serde_json::json;

    fn pin() -> Pin {
        serde_json::from_value(json!({
            "branch":"main", "commit":"a".repeat(40), "project":"/project", "repository":[1, 2]
        }))
        .unwrap()
    }

    fn model() -> Model {
        Model {
            provider: Provider::Claude,
            id: Some("opus".into()),
            backend: None,
        }
    }

    #[test]
    fn comparison_checkout_rechecks_model_resolution_instructions_and_the_pin() {
        let mut catalog = Catalog::sample();
        let model = model();
        let record = Record::comparison_draft(
            "/project".into(),
            "Compare".into(),
            model.clone(),
            catalog.level(&model, Some("high")),
            pin(),
        );
        let mut thread = Thread::new(record, None, Model::default());
        let send = Submission::new(&thread, &catalog, "Compare".into());
        let confirmed = send.clone().confirm(&thread, &catalog).unwrap();
        assert_eq!(confirmed.model, model);
        assert_eq!(confirmed.settings.permissions, Permissions::Manual);
        assert_eq!(confirmed.settings.interaction, InteractionMode::Default);
        thread.set_instructions(Some(true));
        assert!(send.clone().confirm(&thread, &catalog).is_none());
        thread.set_instructions(None);
        let mut different = pin();
        different.commit = "b".repeat(40);
        thread.record.comparison = Some(different);
        assert!(send.clone().confirm(&thread, &catalog).is_none());
        thread.record.comparison = Some(pin());
        let mut group = catalog.listed(&model).unwrap().0.clone();
        group
            .entries
            .iter_mut()
            .find(|entry| entry.id == "opus")
            .unwrap()
            .resolved = "different".into();
        catalog.accept(Provider::Claude, Ok(vec![group]));
        assert!(send.confirm(&thread, &catalog).is_none());
    }

    #[test]
    fn a_pinned_draft_refuses_other_launch_paths_and_cannot_fall_back_to_project_mode() {
        let catalog = Catalog::sample();
        let mut record = Record::new_in_workspace("/project".into(), WorkspaceChoice::Project);
        record.draft = "Compare".into();
        record.permissions = Permissions::Auto;
        record.interaction = InteractionMode::Plan;
        let mut thread = Thread::new(record, None, Model::default());
        thread.executable = Some("/unused".into());
        let idle = thread.idle_prompt(&catalog).unwrap();
        let model = model();
        let action = Action::SubmitComparison {
            message: "Compare".into(),
            effort: catalog.level(&model, Some("high")),
            model: model.clone(),
            pin: pin(),
        };
        // No archive. The first save fails before a checkout or agent can start.
        assert!(matches!(
            thread.perform(&catalog, action.clone()),
            Err(Refusal::Failed(_))
        ));
        assert_eq!(thread.comparison_pin(), Some(&pin()));
        assert_eq!(thread.record().draft, "Compare");
        assert_eq!(thread.record().permissions, Permissions::Manual);
        assert_eq!(thread.record().interaction, InteractionMode::Default);
        assert_eq!(thread.workspace_choice(), WorkspaceChoice::NewWorktree);
        assert!(thread.workspace().is_none());
        assert!(thread.idle_prompt(&catalog).is_none());
        assert_eq!(thread.perform(&catalog, action), Err(Refusal::Outdated));
        assert_eq!(
            thread.perform(&catalog, Action::SubmitIdle(Box::new(idle))),
            Err(Refusal::Outdated)
        );
        assert!(
            thread
                .perform(&catalog, Action::SetWorkspace(WorkspaceChoice::Project))
                .is_err()
        );
        assert!(
            thread
                .perform(
                    &catalog,
                    Action::SubmitWorktree {
                        message: "Compare".into(),
                        models: vec![model.clone()],
                        base: "main".into(),
                        effort: catalog.level(&model, Some("high")),
                        interaction: InteractionMode::Default,
                    }
                )
                .is_err()
        );
        assert_eq!(
            thread.submit_as(
                &catalog,
                "Compare".into(),
                Some(("remote".into(), Delivered::Prompt))
            ),
            Err(Refusal::Busy)
        );
        assert_eq!(thread.submit(&catalog, "Earlier"), Err(Refusal::Outdated));
        assert_eq!(thread.record().draft, "Compare");
        assert!(thread.record().worktree_base().is_none());
        assert_eq!(thread.comparison_pin(), Some(&pin()));
        assert!(!thread.take_effects().iter().any(|effect| matches!(
            effect,
            Effect::Check(..) | Effect::Create(_) | Effect::Agent(..)
        )));
    }

    #[test]
    fn a_first_receipt_supersedes_stale_comparison_metadata_after_a_crash() {
        let mut record =
            Record::comparison_draft("/project".into(), "Review".into(), model(), None, pin());
        record
            .session
            .import_exchange("Review".into(), "Done".into());
        let thread = Thread::new(record, None, Model::default());
        assert!(thread.comparison_pin().is_none());
        assert!(!thread.can_compare());
        assert_eq!(thread.record().turn_count(), 1);
    }
}
