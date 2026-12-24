//! The folder a thread works in. Nothing starts before it has been checked.
use super::{Effect, Refusal, Thread, submission::Submission};
use crate::{archive::Created, history::Record, models::Catalog};
use globe_core::git::{self, Checked, Target, Workspace, Worktree};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What a folder is being readied for.
pub(super) enum Purpose {
    Prompt(Submission),
    /// Something the owner opens, such as a terminal.
    Folder,
}

/// A step that takes time. It has no purpose once that was cancelled, or when
/// the user only asked for a worktree.
pub(super) enum Preparation {
    /// Writing down a queued or a remote client's prompt before it goes anywhere.
    Recording(Option<Purpose>),
    Creating(Option<Purpose>),
    Checking(Option<Purpose>),
}

/// A [`Preparation`] as a copy of the thread needs it: its words, and that
/// it is under way.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) enum Step {
    Recording,
    /// Whether something waits for the folder.
    Creating(bool),
    Checking(bool),
}

impl Preparation {
    pub fn step(&self) -> Step {
        match self {
            Self::Recording(_) => Step::Recording,
            Self::Creating(purpose) => Step::Creating(purpose.is_some()),
            Self::Checking(purpose) => Step::Checking(purpose.is_some()),
        }
    }

    /// The step of a copy. Its purpose only picks the words.
    pub fn of(step: Step) -> Self {
        let purpose = |waits: bool| waits.then_some(Purpose::Folder);
        match step {
            Step::Recording => Self::Recording(None),
            Step::Creating(waits) => Self::Creating(purpose(waits)),
            Step::Checking(waits) => Self::Checking(purpose(waits)),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Recording(_) => "Sending…",
            Self::Creating(None) | Self::Checking(None) => "Finishing setup…",
            Self::Creating(_) => "Creating worktree…",
            Self::Checking(_) => "Checking worktree…",
        }
    }

    /// The words of a step on another computer. They are Globe's own, so a
    /// newer one can have some that this one doesn't.
    pub fn known(step: &str) -> &'static str {
        let known = [
            Step::Recording,
            Step::Creating(false),
            Step::Creating(true),
            Step::Checking(true),
        ];
        let known = known.map(|step| Self::of(step).label());
        let found = known.into_iter().find(|known| *known == step);
        found.unwrap_or("Preparing…")
    }

    pub fn cancel_prompt(&mut self) {
        match self {
            Self::Recording(purpose) | Self::Creating(purpose) | Self::Checking(purpose) => {
                *purpose = None;
            }
        }
    }
}

#[cfg(feature = "test-support")]
thread_local!(static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// How often this OS thread has looked on disk for a repository.
#[cfg(feature = "test-support")]
pub fn disk_lookups() -> usize {
    LOOKUPS.get()
}

/// Asks the disk about each parent folder. Drawing reads [`Thread::repository`].
#[expect(clippy::disallowed_methods, reason = "the cost tests count the calls")]
fn in_repository(record: &Record) -> bool {
    #[cfg(feature = "test-support")]
    LOOKUPS.set(LOOKUPS.get() + 1);
    git::checkout_root(&record.project).is_some()
}

impl Thread {
    /// Whether the project was found in a Git repository. Reads no disk.
    pub fn repository(&self) -> bool {
        self.repository
    }

    /// Checks each parent folder on disk until one is a repository, so only a
    /// thread on screen does it. Returns whether it was found just now.
    pub fn look_for_repository(&mut self) -> bool {
        if self.repository || self.far.is_some() {
            return false;
        }
        self.repository = in_repository(&self.record);
        self.repository
    }

    pub fn default_branch(&self) -> String {
        format!("globe/{}", &self.record.id[..8])
    }

    /// Checks the disk, so that a repository created a moment ago counts. Don't
    /// call it to draw.
    pub fn needs_worktree(&self) -> bool {
        self.can_branch() && (self.repository || in_repository(&self.record))
    }

    /// Whether the thread may still move to its own worktree, if it is in Git.
    pub fn can_branch(&self) -> bool {
        (self.record.session.turns().is_empty()
            || self.record.origin.as_ref().is_some_and(|origin| {
                self.record
                    .sources
                    .last_key_value()
                    .is_some_and(|(i, _)| *i < origin.turns)
                    && self.record.resume(self.choice()).is_none()
            }))
            && self.record.worktree().is_none()
            && self.far.is_none()
    }

    pub fn target(&self) -> Option<Target> {
        Some(Target {
            root: self.archive.as_ref()?.worktree_root(&self.record),
            project: self.record.project.clone(),
            tree: self.record.worktree()?.clone(),
        })
    }

    /// Nothing when the thread has a worktree that Globe cannot locate. It must
    /// not fall back to the project folder. A thread on another computer has
    /// no folder here either.
    pub fn workspace(&self) -> Option<Workspace> {
        if self.far.is_some() {
            return None;
        }
        match self.target() {
            Some(target) => Some(Workspace::Worktree(target)),
            None if self.record.worktree().is_some() => None,
            None => Some(Workspace::Project(self.record.project.clone())),
        }
    }

    pub fn working_directory(&self) -> PathBuf {
        self.workspace()
            .map_or_else(|| self.record.project.clone(), |place| place.path())
    }

    pub fn branch_name(&self) -> Option<&str> {
        match &self.far {
            Some(far) => far.branch.as_deref(),
            None => self.record.worktree().map(|tree| tree.branch.as_str()),
        }
    }

    /// Shows why the folder could not be readied, and holds the queue.
    pub fn fail_folder(&mut self, message: String) -> Refusal {
        self.pause_queue();
        self.error = Some(message.clone());
        self.changed();
        Refusal::Failed(message)
    }

    /// The only way a thread changes folder. Its agent keeps the folder it
    /// started in, and so does whatever its owner opened there.
    fn move_to(&mut self, tree: Worktree) {
        self.record = self.record.clone().in_worktree(tree);
        self.repository = true;
        self.agent = None;
        self.effects.push(Effect::Moved);
    }

    /// Readies the folder for something other than a prompt. [`Effect::Ready`]
    /// hands it over, at once or after a worktree step.
    pub fn open_folder(&mut self) -> Result<(), Refusal> {
        if self.archived() {
            return Err(Refusal::Archived);
        }
        if self.preparing.is_some() {
            return Err(Refusal::Busy);
        }
        self.error = None;
        if let Some((cwd, _)) = self.in_workspace(Purpose::Folder)? {
            self.effects.push(Effect::Ready(cwd));
        }
        Ok(())
    }

    /// Returns the folder when it is ready at once, with what it is for.
    pub(super) fn in_workspace(
        &mut self,
        purpose: Purpose,
    ) -> Result<Option<(Checked, Purpose)>, Refusal> {
        if self.record.worktree().is_some() {
            self.check_workspace(purpose)?;
        } else if self.needs_worktree() {
            self.create_checkout(self.default_branch(), None, Some(purpose))?;
        } else {
            // A project folder has no branch to check, so nothing waits for it.
            return match Workspace::Project(self.record.project.clone()).check() {
                Ok(cwd) => Ok(Some((cwd, purpose))),
                Err(error) => Err(self.fail_folder(error)),
            };
        }
        Ok(None)
    }

    /// Moves the thread to a new branch in its own folder, and sends nothing.
    pub fn create_worktree(&mut self, branch: String, base: Option<String>) -> Result<(), Refusal> {
        self.create_checkout(branch, base, None)
    }

    fn create_checkout(
        &mut self,
        branch: String,
        base: Option<String>,
        purpose: Option<Purpose>,
    ) -> Result<(), Refusal> {
        if self.archived() {
            return Err(Refusal::Archived);
        }
        if self.busy() {
            return Err(Refusal::Busy);
        }
        if !self.needs_worktree() {
            return Err(Refusal::NoWorktree);
        }
        let Some(archive) = &self.archive else {
            return Err(
                self.fail_folder("Globe storage is unavailable. Cannot create a worktree.".into())
            );
        };
        let reply = archive.create(&self.record, branch, base);
        self.error = None;
        self.preparing = Some(Preparation::Creating(purpose));
        self.changed();
        self.effects.push(Effect::Create(reply));
        Ok(())
    }

    /// The result of an [`Effect::Create`].
    pub fn created(&mut self, result: Result<Created, String>) {
        let Some(Preparation::Creating(purpose)) = self.preparing.take() else {
            return;
        };
        let created = match result {
            Ok(created) => created,
            Err(error) => {
                self.fail_folder(error);
                return;
            }
        };
        self.move_to(created.tree);
        self.save_error = created.save_error.is_some();
        if let Some(error) = created.save_error {
            self.fail_folder(error);
        } else if let Some(purpose) = purpose {
            // A failure shows in `error`.
            let _ = self.check_workspace(purpose);
        }
        self.changed();
    }

    fn check_workspace(&mut self, purpose: Purpose) -> Result<(), Refusal> {
        let Some(workspace) = self.workspace() else {
            return Err(self.fail_folder("Cannot locate this thread’s worktree.".into()));
        };
        if self.save_error {
            return Err(
                self.fail_folder("Save this thread before continuing in its worktree.".into())
            );
        }
        self.preparing = Some(Preparation::Checking(Some(purpose)));
        self.changed();
        self.effects.push(Effect::Check(workspace));
        Ok(())
    }

    /// The result of an [`Effect::Check`].
    pub fn checked(&mut self, catalog: &Catalog, result: Result<Checked, String>) {
        let Some(Preparation::Checking(purpose)) = self.preparing.take() else {
            return;
        };
        match (result, purpose) {
            (Ok(cwd), Some(Purpose::Folder)) => self.effects.push(Effect::Ready(cwd)),
            (Ok(cwd), Some(Purpose::Prompt(submission))) => {
                // A failure shows in `error`.
                let _ = self.submit_in(catalog, cwd, submission);
            }
            (Err(error), _) => {
                if !self.busy() {
                    self.agent = None;
                }
                self.fail_folder(format!("Couldn’t verify the worktree. {error}"));
            }
            _ => {}
        }
        self.changed();
    }
}
