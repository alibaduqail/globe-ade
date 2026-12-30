//! What the person at the computer does to a thread, as data, so that it can
//! reach an engine in another process. [`Thread::perform`] is the one place
//! that carries an action out.

use super::{
    Effect, IdlePrompt, Message, Refusal, Reply, Thread, WorkspaceChoice, queue::PromptSource,
};
use crate::{
    accounts::Provider,
    models::{Catalog, Model, State},
};
use globe_core::{
    git::{Pin, github::PullRequest},
    runtime::{InteractionMode, Permissions},
    session::{Picture, RequestId},
};
use serde::{Deserialize, Serialize};

/// One change the desktop makes. Each is the [`Thread`] method of its name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Action {
    OpenTranscript,
    LookForRepository,
    /// How many files of its copy the project lacks.
    NoteOutside(usize),
    /// What GitHub says about its branch.
    NotePull(Option<PullRequest>),
    Links(Box<crate::links::Edit>),
    /// Something may have come into the project, or gone out of it, so its threads with
    /// a copy are counted again.
    CountOutside,
    TogglePin,
    SetGroup {
        expected: Option<globe_core::thread_group::ThreadGroup>,
        group: Option<globe_core::thread_group::ThreadGroup>,
    },
    TopicSnooze {
        group_id: String,
        members: Vec<String>,
        change: super::TopicSnooze,
    },
    MarkRead,
    Hold(bool),
    SetDefault(Model),
    SetInstructions(Option<bool>),
    Remember,
    KeepDraft(Message),
    /// The user took this picture out of the composer.
    Discard(Picture),
    Save,
    SaveIfDirty,
    Rename(String),
    ToggleSettled,
    /// A deadline in milliseconds since 1970, or indefinitely.
    Snooze {
        until_ms: Option<u64>,
    },
    Wake,
    Archive,
    Unarchive,
    SettleIfIdle {
        now_ms: u64,
        in_use: bool,
    },
    Submit(Message),
    /// One of two independent Manual first prompts, from the same commit.
    SubmitComparison {
        message: Message,
        model: Model,
        effort: Option<String>,
        pin: Pin,
    },
    /// A send that leaves the thread must never turn into a queued message.
    SubmitIdle(Box<IdlePrompt>),
    /// Validate the whole selection on the host before the first run. A sibling
    /// repeats the same check for its own model, under its own thread lock.
    SubmitWorktree {
        message: Message,
        models: Vec<Model>,
        base: String,
        effort: Option<String>,
        interaction: InteractionMode,
    },
    Enqueue(Message),
    /// Steer only the reply the user saw when sending this draft.
    Steer {
        turn: usize,
        #[serde(default)]
        target: Option<String>,
        message: Message,
    },
    /// Promote this exact head. A paused idle queue has no running turn.
    SteerQueued {
        turn: Option<usize>,
        #[serde(default)]
        target: Option<String>,
        number: usize,
    },
    Stop,
    Answer {
        request: RequestId,
        reply: Reply,
    },
    ResumeQueue,
    /// At this time, in milliseconds since 1970. With `again`, the last prompt goes
    /// first if it got no whole answer.
    GoOnAt {
        at_ms: u64,
        again: bool,
    },
    /// Takes that back.
    Stay,
    /// See [`Thread::use_selection`].
    UseSelection,
    /// A message goes by its number in [`Queue::previews`](super::Queue::previews).
    /// Once it has left the queue, these three refuse.
    HoldQueued(Option<usize>),
    RewriteQueued {
        number: usize,
        text: String,
    },
    RemoveQueued(usize),
    MoveQueued {
        number: usize,
        before: Option<usize>,
    },
    SetModel(Model),
    SetEffort(String),
    StartFresh(usize),
    SetHistory {
        index: usize,
        enabled: bool,
    },
    /// A client never does this: it changes a thread that has started.
    ChangePermissionsAtTheComputer(Permissions),
    SetInteraction(InteractionMode),
    /// What new threads of the space start on. See [`Thread::start_on`].
    StartOn(Permissions),
    /// The user changed the project preference while the composer was empty.
    StartWorkspace(WorkspaceChoice),
    /// A client never does this: its allow is for one request only. Allows the
    /// request and what it offers, until the agent's process ends.
    AllowForSessionAtTheComputer {
        request: RequestId,
    },
    /// Ends the idle agent, so that nothing allowed for its session is left.
    AskAgain,
    SetWorkspace(WorkspaceChoice),
    OpenFolder,
    CreateWorktree {
        branch: String,
        base: Option<String>,
    },
    RecreateFolder,
    ClearError,
    Report(String),
    FailFolder(String),
}

impl Action {
    /// Whether a window's own copy can answer for it. Such an action only
    /// changes the thread, so a window linked to an engine does not wait. The
    /// window asks some of these about every thread, so waiting would stall it.
    pub(crate) fn quiet(&self) -> bool {
        matches!(
            self,
            Self::OpenTranscript
                | Self::LookForRepository
                | Self::NoteOutside(_)
                | Self::NotePull(_)
                | Self::CountOutside
                | Self::MarkRead
                | Self::Hold(_)
                | Self::SetDefault(_)
                | Self::StartOn(_)
                | Self::StartWorkspace(_)
                | Self::SetInstructions(_)
                | Self::Remember
                | Self::KeepDraft(_)
                | Self::Discard(_)
                | Self::Save
                | Self::SaveIfDirty
                | Self::SettleIfIdle { .. }
                | Self::SetModel(_)
                | Self::SetEffort(_)
                | Self::ClearError
                | Self::Report(_)
                | Self::FailFolder(_)
        )
    }

    /// Whether the user did this. The window does the rest by itself, so a lost
    /// link has nothing to say about them.
    pub(crate) fn by_hand(&self) -> bool {
        !matches!(
            self,
            Self::OpenTranscript
                | Self::LookForRepository
                | Self::NoteOutside(_)
                | Self::NotePull(_)
                | Self::CountOutside
                | Self::MarkRead
                | Self::Hold(_)
                | Self::SetDefault(_)
                | Self::StartOn(_)
                | Self::StartWorkspace(_)
                | Self::SetInstructions(_)
                | Self::Remember
                | Self::KeepDraft(_)
                | Self::Discard(_)
                | Self::Save
                | Self::SaveIfDirty
                | Self::SettleIfIdle { .. }
                | Self::ClearError
                | Self::Report(_)
                | Self::FailFolder(_)
        )
    }
}

/// What an action did, when it did not refuse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Done {
    Yes,
    /// There was nothing to do.
    No,
    /// The archive owner saved this conversation.
    Copied(String),
}

pub type Acted = Result<Done, Refusal>;

impl Thread {
    pub(crate) fn perform(&mut self, catalog: &Catalog, action: Action) -> Acted {
        if self.rewinding && !action.quiet() {
            return Err(Refusal::Busy);
        }
        let acted = self.carry(catalog, action);
        self.stay_if_changed(catalog);
        acted
    }

    fn carry(&mut self, catalog: &Catalog, action: Action) -> Acted {
        let did = |yes| Ok(if yes { Done::Yes } else { Done::No });
        let done = |()| Done::Yes;
        if self.record.board_agent().is_some()
            && matches!(
                action,
                Action::SetModel(_)
                    | Action::SetEffort(_)
                    | Action::SubmitComparison { .. }
                    | Action::SubmitWorktree { .. }
                    | Action::SetWorkspace(_)
                    | Action::StartWorkspace(_)
                    | Action::StartFresh(_)
                    | Action::SetHistory { .. }
                    | Action::AskAgain
                    | Action::UseSelection
                    | Action::CreateWorktree { .. }
            )
        {
            return Err(Refusal::Failed(
                "Manage this agent from the message board.".into(),
            ));
        }
        // The arms that fall through can't refuse.
        match action {
            Action::OpenTranscript => self.open_transcript(),
            Action::Hold(held) => self.set_held(held),
            Action::Remember => self.remember(),
            Action::Discard(picture) => self.discard(&picture),
            Action::Save => self.save(),
            Action::SaveIfDirty => self.save_if_dirty(),
            Action::SetModel(model) => self.set_model(catalog, model),
            Action::SetEffort(level) => self.set_effort(level),
            Action::ClearError => self.clear_error(),
            Action::Report(error) => self.report(error),
            Action::LookForRepository => return did(self.look_for_repository()),
            Action::NoteOutside(count) => return did(self.note_outside(count, None)),
            Action::Links(edit) => return self.edit_links(*edit).and_then(did),
            Action::NotePull(pull) => return did(self.note_pull(pull)),
            Action::CountOutside => {
                let project = self.record.project.clone();
                self.effects.push(Effect::Count(project));
            }
            Action::MarkRead => return did(self.mark_read()),
            Action::SetDefault(model) => return did(self.set_default(model)),
            Action::SetInstructions(answer) => return did(self.set_instructions(answer)),
            Action::KeepDraft(message) => return did(self.keep_draft(message)),
            Action::SettleIfIdle { now_ms, in_use } => {
                return did(self.settle_if_idle(now_ms, in_use));
            }
            Action::TogglePin => return self.toggle_pin().map(done),
            Action::SetGroup { expected, group } => {
                return self.set_group(group, Some(expected.as_ref())).map(done);
            }
            // Only the host can lock the other members and check the complete selection.
            Action::TopicSnooze { .. } => return Err(Refusal::NotOpen),
            Action::Rename(name) => return self.rename(&name).map(done),
            Action::ToggleSettled => return self.toggle_settled().map(done),
            Action::Snooze { until_ms } => return self.snooze(until_ms).map(done),
            Action::Wake => return did(self.wake()),
            Action::Archive => return self.archive_thread().map(done),
            Action::Unarchive => return did(self.unarchive()),
            Action::Submit(message) => return self.submit(catalog, message).map(done),
            Action::SubmitComparison {
                message,
                model,
                effort,
                pin,
            } => {
                return self
                    .submit_comparison(catalog, message, model, effort, pin)
                    .map(done);
            }
            Action::SubmitIdle(prompt) => return self.submit_idle(catalog, *prompt).map(done),
            Action::SubmitWorktree {
                message,
                models,
                base,
                effort,
                interaction,
            } => {
                self.check_runs(
                    catalog,
                    &models,
                    &message,
                    &base,
                    effort.as_deref(),
                    interaction,
                )
                .map_err(|why| self.fail_folder(why))?;
                // Explicit even for HEAD. A Git folder can disappear between
                // selection and checkout. Never fall back to the project.
                if self.record.worktree().is_none() {
                    self.record.worktree_base = Some(base);
                }
                self.save();
                return self.submit(catalog, message).map(done);
            }
            Action::Enqueue(message) => return self.enqueue(catalog, message).map(done),
            Action::Steer {
                turn,
                target,
                message,
            } => {
                return self.steer(catalog, turn, target, message).map(done);
            }
            Action::SteerQueued {
                turn,
                target,
                number,
            } => {
                return self.steer_queued(catalog, turn, target, number).map(done);
            }
            Action::Stop => return self.stop().map(done),
            Action::Answer { request, reply } => {
                return self
                    .answer_from(catalog, &request, reply, PromptSource::Composer)
                    .map(done);
            }
            Action::ResumeQueue => return self.resume_queue(catalog).map(done),
            Action::GoOnAt { at_ms, again } => {
                return self.go_on_at(catalog, at_ms, again).map(done);
            }
            Action::Stay => self.stay_for_good(),
            Action::UseSelection => return self.use_selection(catalog).map(done),
            Action::HoldQueued(held) => return self.hold_queued(catalog, held).map(done),
            Action::RewriteQueued { number, text } => {
                return self.rewrite_queued(catalog, number, &text).map(done);
            }
            Action::MoveQueued { number, before } => {
                return self.move_queued(catalog, number, before).map(done);
            }
            Action::RemoveQueued(number) => {
                return self.remove_queued(catalog, number).map(done);
            }
            Action::StartFresh(turn) => return self.start_fresh(turn).map(done),
            Action::SetHistory { index, enabled } => {
                return self.set_history(index, enabled).map(done);
            }
            Action::StartOn(permissions) => self.start_on(permissions),
            Action::StartWorkspace(choice) => return did(self.start_workspace(choice)),
            Action::SetInteraction(mode) => return self.set_interaction(catalog, mode).map(done),
            Action::ChangePermissionsAtTheComputer(permissions) => {
                return self
                    .change_permissions_at_the_computer(permissions)
                    .map(done);
            }
            Action::AllowForSessionAtTheComputer { request } => {
                return self.allow_for_session_at_the_computer(&request).map(done);
            }
            Action::AskAgain => return self.ask_again().map(done),
            Action::SetWorkspace(choice) => return did(self.set_workspace(choice)?),
            Action::OpenFolder => return self.open_folder().map(done),
            Action::CreateWorktree { branch, base } => {
                return self.create_worktree(branch, base).map(done);
            }
            Action::RecreateFolder => return self.recreate_folder().map(done),
            Action::FailFolder(why) => return Err(self.fail_folder(why)),
        }
        Ok(Done::Yes)
    }

    fn check_runs(
        &self,
        catalog: &Catalog,
        models: &[Model],
        message: &Message,
        base: &str,
        effort: Option<&str>,
        interaction: InteractionMode,
    ) -> Result<(), String> {
        let record = self.record();
        if !self.open()
            || !record.unsent()
            || self.comparison_pin().is_some()
            || record.origin.is_some()
            || record.parent().is_some()
            || self.at_work()
            || self.held()
            || !self.queue().is_empty()
            || record.draft_message() != *message
            || message.is_blank()
            || models.first() != Some(self.choice())
            || record.effort.as_deref() != effort
            || record.interaction != interaction
            || self.workspace_choice() != WorkspaceChoice::NewWorktree
            || record
                .worktree_base
                .as_deref()
                .is_some_and(|chosen| chosen != base)
            || record
                .worktree()
                .is_some_and(|tree| tree.base.as_deref().unwrap_or("HEAD") != base)
        {
            return Err(
                "The draft or its settings changed. Review the selection before sending.".into(),
            );
        }
        if record.permissions != Permissions::Manual {
            return Err("Choose Supervised permissions to run several models.".into());
        }
        if !message.pictures.is_empty() {
            return Err("Remove attachments or choose one model before sending.".into());
        }
        let mut selected = std::collections::HashSet::new();
        for model in models {
            model.validate()?;
            let name = catalog.name(model);
            if model.provider == Provider::Acp {
                return Err("ACP agents manage their own permissions. Choose one model or remove the ACP agent.".into());
            }
            let Some((group, entry)) = catalog.listed(model) else {
                return Err(format!(
                    "{name} is no longer listed. Choose a listed model for each run."
                ));
            };
            if group.state != State::Ready || !self.can_launch(model, catalog) {
                return Err(format!("{name} is unavailable. Check Settings → Accounts."));
            }
            if let Some(level) = effort
                && !entry.efforts.iter().any(|e| e == level)
            {
                return Err(format!(
                    "{name} does not support {level} effort. Pick a shared effort or choose one model."
                ));
            }
            let id = if entry.resolved.is_empty() {
                &entry.id
            } else {
                &entry.resolved
            };
            if !selected.insert((group.provider, &group.backend, id)) {
                return Err(format!(
                    "{name} was selected twice. Choose distinct models."
                ));
            }
        }
        Ok(())
    }
}
