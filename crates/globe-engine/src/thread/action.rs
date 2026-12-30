//! What the person at the computer does to a thread, as data, so that it can
//! reach an engine in another process. [`Thread::perform`] is the one place
//! that carries an action out.

use super::{Effect, Message, Refusal, Reply, Thread};
use crate::models::{Catalog, Model};
use globe_core::{
    git::{Pin, github::PullRequest},
    runtime::Permissions,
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
    /// Something may have come into the project, or gone out of it, so its threads with
    /// a copy are counted again.
    CountOutside,
    TogglePin,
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
    Enqueue(Message),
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
    SetModel(Model),
    SetEffort(String),
    StartFresh(usize),
    /// A client never does this: it changes a thread that has started.
    ChangePermissionsAtTheComputer(Permissions),
    /// What new threads of the space start on. See [`Thread::start_on`].
    StartOn(Permissions),
    /// A client never does this: its allow is for one request only. Allows the
    /// request and what it offers, until the agent's process ends.
    AllowForSessionAtTheComputer {
        request: RequestId,
    },
    /// Ends the idle agent, so that nothing allowed for its session is left.
    AskAgain,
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
}

pub type Acted = Result<Done, Refusal>;

impl Thread {
    pub(crate) fn perform(&mut self, catalog: &Catalog, action: Action) -> Acted {
        let acted = self.carry(catalog, action);
        self.stay_if_changed(catalog);
        acted
    }

    fn carry(&mut self, catalog: &Catalog, action: Action) -> Acted {
        let did = |yes| Ok(if yes { Done::Yes } else { Done::No });
        let done = |()| Done::Yes;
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
            Action::Rename(name) => return self.rename(&name).map(done),
            Action::ToggleSettled => return self.toggle_settled().map(done),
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
            Action::Enqueue(message) => return self.enqueue(catalog, message).map(done),
            Action::Stop => return self.stop().map(done),
            Action::Answer { request, reply } => {
                return self.answer(catalog, &request, reply).map(done);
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
            Action::RemoveQueued(number) => {
                return self.remove_queued(catalog, number).map(done);
            }
            Action::StartFresh(turn) => return self.start_fresh(turn).map(done),
            Action::StartOn(permissions) => self.start_on(permissions),
            Action::ChangePermissionsAtTheComputer(permissions) => {
                return self
                    .change_permissions_at_the_computer(permissions)
                    .map(done);
            }
            Action::AllowForSessionAtTheComputer { request } => {
                return self.allow_for_session_at_the_computer(&request).map(done);
            }
            Action::AskAgain => return self.ask_again().map(done),
            Action::OpenFolder => return self.open_folder().map(done),
            Action::CreateWorktree { branch, base } => {
                return self.create_worktree(branch, base).map(done);
            }
            Action::RecreateFolder => return self.recreate_folder().map(done),
            Action::FailFolder(why) => return Err(self.fail_folder(why)),
        }
        Ok(Done::Yes)
    }
}
