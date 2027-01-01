//! The folder a thread works in. Nothing starts before it has been checked.
use super::{Effect, Refusal, Thread, WorkspaceChoice, submission::Submission};
use crate::{archive::Archive, history::named_after, models::Catalog};
use globe_core::{
    git::{
        self, Again, Checked, Kept, Stop, Target, Unusable, Workspace, Worktree,
        github::PullRequest,
    },
    login_shell,
    session::{Outcome, TurnState},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What a folder is being readied for.
pub(super) enum Purpose {
    Prompt(Box<Submission>),
    /// Something the owner opens, such as a terminal.
    Folder,
}

/// A step that takes time. It has no purpose once that was cancelled, or when
/// the user only asked for a worktree.
pub(super) enum Preparation {
    /// Reading the transcript that a prompt goes on from.
    Opening(Option<Box<Submission>>),
    /// Reading the transcript, because the last prompt in it goes out again at this
    /// time. See [`Thread::go_on_at`].
    OpeningFor(u64),
    /// Writing down a queued or a remote client's prompt before it goes anywhere.
    Recording(Option<Purpose>),
    Creating(Option<Purpose>, Stop),
    /// Writing down that the thread has a worktree, before anything runs there.
    Saving(Option<Purpose>),
    /// The caller is being detached. Only setup can be cancelled after that.
    Handoff(Option<Stop>),
    AddingRepository(Stop),
    /// A new prompt waits for the previous reply's snapshot.
    WaitingForSnapshot(Option<Purpose>),
    /// First writes down how the copy is, which can be stopped.
    Checking(Option<Purpose>, Stop),
    /// This thread is a copy, and the engine takes the step.
    Elsewhere(Step),
}

/// A [`Preparation`] as a copy of the thread needs it.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) struct Step {
    words: Words,
    /// Whether a prompt goes out once this is done.
    has_prompt: bool,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Words {
    Opening,
    Sending,
    Stopping,
    Copying,
    Finishing,
    Checking,
}

impl Preparation {
    pub fn step(&self) -> Step {
        let words = match self {
            Self::Opening(_) | Self::OpeningFor(_) => Words::Opening,
            Self::Recording(_) => Words::Sending,
            Self::Creating(_, stop) | Self::AddingRepository(stop) if stop.stopped() => {
                Words::Stopping
            }
            Self::Creating(..)
            | Self::Saving(_)
            | Self::Handoff(None)
            | Self::AddingRepository(_) => Words::Copying,
            Self::Handoff(Some(stop)) if stop.stopped() => Words::Stopping,
            Self::Handoff(Some(_)) => Words::Finishing,
            Self::Checking(_, stop) if stop.stopped() => Words::Stopping,
            Self::Checking(None, _) => Words::Finishing,
            Self::WaitingForSnapshot(None) => Words::Stopping,
            Self::WaitingForSnapshot(Some(_)) | Self::Checking(..) => Words::Checking,
            Self::Elsewhere(step) => return *step,
        };
        Step {
            words,
            has_prompt: self.has_prompt(),
        }
    }

    pub fn label(&self) -> &'static str {
        match self.step().words {
            Words::Opening => "Opening…",
            Words::Sending => "Sending…",
            Words::Stopping => "Stopping…",
            Words::Copying => "Making the copy…",
            Words::Finishing => "Finishing setup…",
            Words::Checking => "Checking the copy…",
        }
    }

    /// Whether a prompt goes out once this is done.
    pub fn has_prompt(&self) -> bool {
        match self {
            Self::Opening(submission) => submission.is_some(),
            Self::Recording(purpose)
            | Self::Creating(purpose, _)
            | Self::Saving(purpose)
            | Self::WaitingForSnapshot(purpose)
            | Self::Checking(purpose, _) => matches!(purpose, Some(Purpose::Prompt(_))),
            Self::OpeningFor(_) | Self::Handoff(_) | Self::AddingRepository(_) => false,
            Self::Elsewhere(step) => step.has_prompt,
        }
    }

    /// Returns the prompt if nothing was written down about it yet.
    pub fn cancel(&mut self) -> Option<Submission> {
        match self {
            Self::Opening(submission) => return submission.take().map(|s| *s),
            Self::Creating(purpose, stop) | Self::Checking(purpose, stop) => {
                stop.now();
                *purpose = None;
            }
            Self::Recording(purpose)
            | Self::Saving(purpose)
            | Self::WaitingForSnapshot(purpose) => {
                *purpose = None;
            }
            Self::OpeningFor(_) => *self = Self::Opening(None),
            Self::Handoff(Some(stop)) | Self::AddingRepository(stop) => stop.now(),
            Self::Handoff(None) | Self::Elsewhere(_) => {}
        }
        None
    }
}

#[cfg(feature = "test-support")]
thread_local!(static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// How often this OS thread has looked on disk for a repository.
#[cfg(feature = "test-support")]
pub fn disk_lookups() -> usize {
    LOOKUPS.get()
}

#[derive(PartialEq)]
enum Found {
    Nothing,
    /// There is no commit for a branch to start at, so the thread works in the
    /// project itself, as it does without Git.
    NoCommit,
    Repository,
}

/// Asks the disk about each parent folder. Drawing reads [`Thread::repository`].
#[expect(clippy::disallowed_methods, reason = "the cost tests count the calls")]
fn find_repository(project: &Path) -> Found {
    #[cfg(feature = "test-support")]
    LOOKUPS.set(LOOKUPS.get() + 1);
    match git::checkout_root(project) {
        None => Found::Nothing,
        Some(root) if git::has_commit(root) => Found::Repository,
        Some(_) => Found::NoCommit,
    }
}

/// A few words of a prompt or a title, for the name of a branch. Nothing when
/// none of them can be written in ASCII.
fn slug(text: &str) -> String {
    let mut slug = String::new();
    // A long word is a link, a path or a key.
    let words = text.split_whitespace().filter(|word| word.len() <= 24);
    let parts = words.flat_map(|word| word.split(|c: char| !c.is_ascii_alphanumeric()));
    for part in parts.filter(|part| !part.is_empty()).take(6) {
        if slug.len() + part.len() > 36 {
            break;
        }
        slug.push_str(&part.to_ascii_lowercase());
        slug.push('-');
    }
    slug
}

/// The branch for a thread with this id, named after these words.
pub(crate) fn branch_name(id: &str, words: &str) -> String {
    match slug(words) {
        slug if slug.is_empty() => format!("globe/{}", &id[..8]),
        slug => format!("globe/{slug}{}", &id[..4]),
    }
}

/// See [`Thread::look_back`].
#[derive(Clone, Debug)]
pub struct LookBack {
    /// How the copy was then, and the folder that has it.
    pub kept: Kept,
    pub stores: PathBuf,
    /// The words of the message that this was before, unless it is the last one.
    pub said: Option<String>,
}

/// A turn keeps its transcript number even when the newest turn moves to the
/// top of the picker. The two snapshots must belong to this very same turn.
#[derive(Clone, Debug)]
pub struct TurnChanges {
    pub number: usize,
    pub said: String,
    pub stores: PathBuf,
    pub snapshots: Result<(Kept, Kept), String>,
}

impl Thread {
    /// Whether the project was found in a Git repository that has a commit.
    /// Reads no disk.
    pub fn repository(&self) -> bool {
        self.repository
    }

    pub fn direct_checkout(&self) -> bool {
        self.direct_checkout
    }

    pub fn action_store(&self) -> Option<PathBuf> {
        let archive = self.archive.as_ref()?;
        let root = archive.root();
        (self.record.worktree().is_some()
            && self.record.board_agent().is_none()
            && self.record.delegation().is_none()
            && archive.worktree_root(&self.record) == root.join("worktrees").join(&self.record.id))
        .then(|| root.to_owned())
    }

    /// Whether the project was found in a Git repository without a commit.
    pub fn awaits_commit(&self) -> bool {
        self.no_commit
    }

    /// Checks each parent folder on disk until one is a repository, so only a
    /// thread on screen does it. Returns whether the answer changed. A thread
    /// with a worktree hears later which branch it is on.
    pub fn look_for_repository(&mut self) -> bool {
        if self.repository {
            if self.preparing.is_none() {
                self.look();
            }
            return false;
        }
        let found = find_repository(&self.record.project);
        let before = (self.repository, self.no_commit);
        self.repository = found == Found::Repository;
        self.no_commit = found == Found::NoCommit;
        before != (self.repository, self.no_commit)
    }

    /// Asks which branch the worktree is on.
    pub(super) fn look(&mut self) {
        if let Some(target) = self.target() {
            self.effects.push(Effect::Look(Workspace::Worktree(target)));
        }
    }

    /// How many files of the copy aren't in the project, as far as anybody looked.
    pub fn outside(&self) -> usize {
        self.record.outside.unwrap_or_default()
    }

    /// The same, or nothing if nobody has counted yet.
    pub(crate) fn last_count(&self) -> Option<usize> {
        self.record.outside
    }

    /// Whether that is known, or nobody ever worked there. An older build never counted.
    pub(super) fn counted(&self) -> bool {
        self.record.outside.is_some() || self.record.bare() || self.target().is_none()
    }

    pub(crate) fn counted_at(&self) -> Option<&str> {
        self.counted_at.as_deref()
    }

    /// Somebody looked, when the base branch was at this commit. Returns whether that is
    /// news.
    pub fn note_outside(&mut self, count: usize, base: Option<String>) -> bool {
        self.counted_at = base;
        let news = self.record.outside != Some(count);
        if news {
            self.record.outside = Some(count);
            self.save();
            self.changed();
        }
        news
    }

    /// Somebody asked GitHub about the branch. Returns whether the answer is news.
    pub(super) fn note_pull(&mut self, pull: Option<PullRequest>) -> bool {
        let news = self.record.pull != pull;
        if news {
            self.record.pull = pull;
            self.save();
            self.changed();
            // Whether it has all of the work is for Git to say.
            self.look();
        }
        news
    }

    pub(crate) fn pull_head(&self) -> Option<String> {
        Some(self.record.pull.as_ref()?.head.clone())
    }

    /// Whether the copy has work that the pull request with this head doesn't.
    pub(crate) fn note_beyond(&mut self, head: &str, beyond: bool) {
        if self.pull_head().is_some_and(|now| now == head) && self.record.beyond != beyond {
            self.record.beyond = beyond;
            self.save();
            self.changed();
        }
    }

    /// The result of an [`Effect::Look`].
    pub fn looked(&mut self, place: &Checked) {
        if self.comparison_pin().is_none()
            && self.record.handoff_root.is_none()
            && let Some(branch) = place.branch()
            && self.record.follow_branch(branch)
        {
            self.save();
            self.changed();
        }
    }

    /// The branch that a new worktree gets: a few words of the thread's title or
    /// of what it is about to be asked, and enough of its id to be the only one.
    pub fn default_branch(&self) -> String {
        self.branch_for(&self.record.draft)
    }

    fn branch_for(&self, prompt: &str) -> String {
        let words = if self.record.untitled() {
            super::opening(prompt)
        } else {
            &self.record.title
        };
        branch_name(&self.record.id, words)
    }

    /// Checks the disk, so that a repository created a moment ago counts. Don't
    /// call it to draw.
    pub fn needs_worktree(&self) -> bool {
        self.can_branch()
            && (self.comparison_pin().is_some()
                || self.record.worktree_base.is_some()
                || self.repository
                || find_repository(&self.record.project) == Found::Repository)
    }

    /// The choice for this draft, kept with its messages even after checkout.
    pub fn workspace_choice(&self) -> WorkspaceChoice {
        self.record.workspace_choice
    }

    pub(super) fn start_workspace(&mut self, choice: WorkspaceChoice) -> bool {
        if !self.vacant()
            || self.comparison_pin().is_some()
            || self.record.saved
            || self.record.worktree_base.is_some()
            || self.record.model.is_some()
            || self.record.effort.is_some()
            || self.workspace_choice() == choice
        {
            return false;
        }
        self.record.starting_workspace = choice;
        self.record.workspace_choice = choice;
        self.changed();
        true
    }

    pub(super) fn set_workspace(&mut self, choice: WorkspaceChoice) -> Result<bool, Refusal> {
        if self.record.side_chat().is_some() || self.comparison_pin().is_some() {
            return Err(Refusal::NoWorktree);
        }
        if self.at_work() {
            return Err(Refusal::Busy);
        }
        if !self.record.unsent() {
            return Err(Refusal::Sent);
        }
        if self.record.worktree().is_some() {
            return Err(Refusal::NoWorktree);
        }
        if self.workspace_choice() == choice {
            return Ok(false);
        }
        if !self.repository {
            self.look_for_repository();
            if !self.repository {
                return Err(Refusal::NoWorktree);
            }
        }
        if !self.record.queue.is_empty() {
            self.record.queue.paused = true;
        }
        self.record.workspace_choice = choice;
        self.record.worktree_base = None;
        self.clear_error();
        self.save();
        self.changed();
        Ok(true)
    }

    /// Whether the thread may still move to its own worktree, if it is in Git.
    pub fn can_branch(&self) -> bool {
        self.workspace_choice() == WorkspaceChoice::NewWorktree
            && (self.record.unsent()
                || self.record.origin.as_ref().is_some_and(|origin| {
                    self.record
                        .sources
                        .last_key_value()
                        .is_some_and(|(i, _)| *i < origin.turns)
                        && self.record.resume(self.choice()).is_none()
                }))
            && self.record.worktree().is_none()
    }

    pub fn target(&self) -> Option<Target> {
        Some(Target {
            root: self.archive.as_ref()?.worktree_root(&self.record),
            project: self.record.project.clone(),
            tree: self.record.worktree()?.clone(),
        })
    }

    /// Nothing when the thread has a worktree that Globe cannot locate. It must
    /// not fall back to the project folder.
    pub fn workspace(&self) -> Option<Workspace> {
        if let Some(fork) = self.record.repository_fork() {
            return Some(fork.destination.pinned_workspace());
        }
        match self.target() {
            Some(target) => Some(Workspace::Worktree(target)),
            None if self.record.worktree().is_some() || self.comparison_pin().is_some() => None,
            None => Some(Workspace::Project(self.record.project.clone())),
        }
    }

    /// Whether Git can tell what changed where the thread works.
    pub fn reviewable(&self) -> bool {
        match self.record.worktree() {
            Some(_) => self.archive.is_some(),
            // A local draft shares the project's edits, including its index.
            None => {
                self.repository
                    && (!self.record.unsent()
                        || self.workspace_choice() == WorkspaceChoice::Project)
            }
        }
    }

    pub fn working_directory(&self) -> PathBuf {
        self.workspace()
            .map_or_else(|| self.record.project.clone(), |place| place.path())
    }

    pub fn branch_name(&self) -> Option<&str> {
        self.record.worktree().map(|tree| tree.branch.as_str())
    }

    /// Shows why the folder could not be readied, and holds the queue.
    pub fn fail_folder(&mut self, message: String) -> Refusal {
        self.pause_queue();
        self.error = Some(message.clone());
        self.changed();
        Refusal::Failed(message)
    }

    /// The user may look elsewhere by the time a prompt turns out not to go.
    pub(super) fn unread_if_sent(&mut self, purpose: &Option<Purpose>) {
        self.record.unread |= matches!(purpose, Some(Purpose::Prompt(_)));
    }

    /// The only way a thread changes folder. Its agent keeps the folder it
    /// started in, and so does whatever its owner opened there.
    fn move_to(&mut self, tree: Worktree) {
        self.record = self.record.clone().in_worktree(tree);
        self.repository = true;
        self.agent = None;
        self.effects.push(Effect::Moved);
    }

    pub(crate) fn can_handoff(&self) -> bool {
        !self.held()
            && self.comparison_pin().is_none()
            && self.on_finish.is_none()
            && self.pending_answer.is_none()
            && self.record.parent.is_none()
            && self.record.side_chat().is_none()
            && self.record.worktree().is_none()
            && self.record.worktree_base.is_none()
            && self.record.workspace_choice == WorkspaceChoice::Project
            && self.record.queue.is_empty()
            && self.goes_on_ms().is_none()
            && !self.record.has_draft()
            && !self.left_running()
            && !self.delegating
            && !self.watching()
            && !self.goal().is_some_and(globe_core::goals::Goal::active)
            && self.keeping.is_none()
    }

    /// Whether nothing runs, waits or will start by itself, in a checkout that
    /// belongs to this conversation alone. See [`crate::engine::cli::moves`].
    pub(crate) fn can_move(&self) -> bool {
        !self.held()
            && !self.at_work()
            && self.comparison_pin().is_none()
            && self.on_finish.is_none()
            && self.pending_answer.is_none()
            && self.keeping.is_none()
            && self.record.queue.is_empty()
            && self.goes_on_ms().is_none()
            && !self.goal().is_some_and(globe_core::goals::Goal::active)
            && self.record.side_chat().is_none()
            && self.record.delegation().is_none()
            && self.record.board_agent().is_none()
            && self.record.repository_fork().is_none()
            && self
                .record
                .worktree()
                .is_none_or(|tree| tree.companions.is_empty())
    }

    pub(crate) fn stop_for_handoff(
        &mut self,
        turn: usize,
        setup: Option<Stop>,
    ) -> Result<(u64, globe_core::runtime::Runtime), Refusal> {
        self.interrupt_turn(turn)?;
        let stopped = self.force_stop_agent()?.ok_or(Refusal::Idle)?;
        self.preparing = Some(Preparation::Handoff(setup));
        Ok(stopped)
    }

    pub(crate) fn bind_handoff(
        &mut self,
        tree: Worktree,
        root: PathBuf,
    ) -> Option<crate::archive::Saving> {
        if !matches!(self.preparing, Some(Preparation::Handoff(_)))
            || self.agent.is_some()
            || self.replying()
            || self.left_running()
            || self.delegating
            || self.stopping
            || self.record.worktree().is_some()
        {
            return None;
        }
        for source in self.record.sources.values_mut() {
            source.session = None;
            source.reached = None;
        }
        self.record.fork = None;
        self.record.handoff_root = Some(root);
        self.suggestion = None;
        self.lost = false;
        self.clear_error();
        self.move_to(tree);
        self.changed();
        self.begin_save()
    }

    pub(crate) fn reserve_repository(&mut self, parent: &Target, stop: &Stop) -> bool {
        if !self.open()
            || self.held()
            || self.comparison_pin().is_some()
            || self.has_unsettled_work()
            || self.agent.is_some()
            || self.keeping.is_some()
            || !self.record.unsent()
            || self.record.origin.is_some()
            || self.record.delegation().is_some()
            || self.record.side_chat().is_some()
            || self.archive().and_then(Archive::writable_root).is_none()
            || self.target().as_ref() != Some(parent)
        {
            return false;
        }
        self.preparing = Some(Preparation::AddingRepository(stop.clone()));
        self.changed();
        true
    }

    pub(crate) fn attach_repository(&mut self, tree: Worktree) -> Option<crate::archive::Saving> {
        if !matches!(self.preparing, Some(Preparation::AddingRepository(_)))
            || !self.record.unsent()
        {
            return None;
        }
        self.record = self.record.clone().in_worktree(tree);
        self.record.touch();
        self.effects.push(Effect::Moved);
        self.changed();
        self.begin_save()
    }

    pub(crate) fn finish_checkout_change(&mut self, result: &Result<(), String>) {
        if matches!(
            self.preparing,
            Some(Preparation::Handoff(_) | Preparation::AddingRepository(_))
        ) {
            self.preparing = None;
            if let Err(why) = result {
                self.fail_folder(why.clone());
            }
            self.changed();
        }
    }

    /// Readies the folder for something other than a prompt. [`Effect::Ready`]
    /// hands it over, at once or after a worktree step.
    pub fn open_folder(&mut self) -> Result<(), Refusal> {
        if self.preparing.is_some() {
            return Err(Refusal::Busy);
        }
        if self.comparison_pin().is_some() {
            return Err(self.fail_folder(
                "Send the comparison draft before opening tools in this copy.".into(),
            ));
        }
        self.clear_error();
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
        // The check also waits for the user's PATH, off this thread.
        if self.comparison_pin().is_some() && self.record.worktree().is_none() {
            self.create_checkout(
                format!("globe/compare-{}", self.record.id),
                None,
                Some(purpose),
            )?;
        } else if self.record.worktree().is_some()
            || self.record.repository_fork().is_some()
            || matches!(purpose, Purpose::Prompt(_)) && self.delivery_checkout().is_some()
            || login_shell::asking() && !self.needs_worktree()
        {
            self.check_workspace(purpose)?;
        } else if self.needs_worktree() {
            let branch = match &purpose {
                Purpose::Prompt(submission) => self.branch_for(&submission.entry().1.text),
                Purpose::Folder => self.default_branch(),
            };
            let base = self
                .record
                .worktree_base
                .clone()
                .filter(|base| base != "HEAD");
            self.create_checkout(branch, base, Some(purpose))?;
        } else {
            // A project folder has no branch to check, so nothing waits for it.
            return match Workspace::Project(self.record.project.clone()).check() {
                Ok(cwd) => Ok(Some((cwd, purpose))),
                Err(error) => Err(self.fail_folder(error.to_string())),
            };
        }
        Ok(None)
    }

    /// Moves the thread to a new branch in its own folder, and sends nothing.
    pub fn create_worktree(&mut self, branch: String, base: Option<String>) -> Result<(), Refusal> {
        if self.comparison_pin().is_some() {
            return Err(
                self.fail_folder("Send the comparison draft to make its pinned copy.".into())
            );
        }
        self.create_checkout(branch, base, None)
    }

    fn create_checkout(
        &mut self,
        branch: String,
        base: Option<String>,
        purpose: Option<Purpose>,
    ) -> Result<(), Refusal> {
        if self.busy() {
            return Err(Refusal::Busy);
        }
        if !self.needs_worktree() {
            return Err(Refusal::NoWorktree);
        }
        let Some(archive) = &self.archive else {
            return Err(self.fail_folder(
                "Globe can’t reach its storage, so it can’t make a copy of the project.".into(),
            ));
        };
        let (project, root) = (
            self.record.project.clone(),
            archive.worktree_root(&self.record),
        );
        let pin = self.record.comparison.clone();
        let direct = match &purpose {
            Some(Purpose::Prompt(submission)) => submission.direct,
            Some(Purpose::Folder) | None => true,
        } && self.flight.is_none()
            // A setup command could change the exact files the user reviewed.
            && pin.is_none()
            && self.record.board_agent().is_none()
            && self.record.delegation().is_none()
            && !self.record.queue.sending;
        let store = archive
            .writable_root()
            .filter(|_| direct)
            .map(Path::to_owned);
        self.make(purpose, move |stop| {
            let start = match &pin {
                Some(pin) => git::Start::Pinned(pin),
                None => git::Start::Branch(base.as_deref()),
            };
            let tree = git::create(&project, &root, &branch, start, stop)?;
            let target = Target {
                project,
                root,
                tree,
            };
            let setup = store.map(|store| {
                globe_core::runtime::repositories::actions::setup(&store, &target, stop)
            });
            Ok(Again {
                tree: target.tree,
                without: None,
                setup,
            })
        });
        Ok(())
    }

    /// Whether the error on show is that the worktree was deleted, which
    /// [`Thread::recreate_folder`] can mend.
    pub fn folder_gone(&self) -> bool {
        self.gone.is_some() && self.gone == self.error && !self.busy()
    }

    /// Writes down how the copy is after a reply, in case somebody deletes it. The next
    /// prompt does that too, but nobody knows when that comes.
    pub(super) fn keep_after(&mut self) {
        let turn = self.record.session.turns().len().checked_sub(1);
        let stores = self.archive.as_ref().map(Archive::kept_folder);
        if let Some(((target, stores), turn)) = self.target().zip(stores).zip(turn)
            && !self.keeps_slowly()
        {
            self.keeping = Some(turn);
            self.effects
                .push(Effect::Keep(target, stores, turn, Stop::default()));
        }
    }

    pub fn saving_reply(&self) -> Option<usize> {
        self.keeping
            .filter(|&turn| turn + 1 == self.record.turn_count())
    }

    /// The result of an [`Effect::Keep`]. It counts only until something else has begun
    /// there.
    pub(crate) fn kept_after(&mut self, turn: usize, kept: Result<Kept, String>) {
        if self.keeping != Some(turn) {
            return;
        }
        self.keeping = None;
        let last = turn + 1 == self.record.session.turns().len() && !self.replying();
        if last && let Some(source) = self.record.sources.get_mut(&turn) {
            match kept {
                Ok(kept) => source.after = Some(kept),
                Err(why) => {
                    source.after = None;
                    source.not_kept.get_or_insert(why);
                }
            }
            self.save();
        }
        if let Some(Preparation::WaitingForSnapshot(purpose)) = &mut self.preparing {
            let next = purpose.take();
            self.preparing = None;
            if let Some(next) = next
                && !self.retiring
            {
                let _ = self.check_workspace(next);
            }
        }
        self.changed();
    }

    /// What took too long once would hold up every prompt.
    fn keeps_slowly(&self) -> bool {
        let last = self.record.sources.values().next_back();
        last.is_some_and(|last| last.not_kept.as_deref() == Some(git::TOO_SLOW))
    }

    /// The snapshots available for review, newest first. Imports can have a
    /// transcript without any local snapshots. Never substitute the next prompt
    /// for a missing end, since the user can edit the files between prompts.
    pub fn turn_changes(&self) -> Vec<TurnChanges> {
        self.record
            .sources
            .keys()
            .rev()
            .filter_map(|index| self.review_for(*index))
            .collect()
    }

    /// Return one pair without walking the entire conversation on the chat page.
    pub fn review_for(&self, index: usize) -> Option<TurnChanges> {
        let archive = self.archive.as_ref()?;
        if !self.record.opened() || self.record.worktree().is_none() {
            return None;
        }
        let source = self.record.sources.get(&index)?;
        let turn = self.record.session.turns().get(index)?;
        if source.kept.is_none() && source.after.is_none() && source.not_kept.is_none() {
            return None;
        }
        let said = match turn.prompt.as_deref() {
            Some(text) => named_after(&text[..text.floor_char_boundary(1024)]),
            None => "Background reply".into(),
        };
        let snapshots = match (&source.kept, &source.after) {
            (Some(before), Some(after)) => self
                .check_turn_pair(index, before, after)
                .map(|()| (before.clone(), after.clone())),
            (None, _) => Err(source
                .not_kept
                .clone()
                .unwrap_or_else(|| "There is no snapshot from before this turn.".into())),
            (_, None) => Err(source
                .not_kept
                .clone()
                .unwrap_or_else(|| "No final snapshot. Refresh if the reply just ended.".into())),
        };
        Some(TurnChanges {
            number: index + 1,
            said,
            stores: archive.kept_folder(),
            snapshots,
        })
    }

    /// Where somebody who read everything up to their last message goes on. Nothing if that
    /// isn't known, or if all of the work is since then.
    pub fn look_back(&self) -> Option<LookBack> {
        if !self.record.opened() {
            // How the replies ended is only on disk yet.
            return None;
        }
        let parent = self.record.parent();
        let turns = self.record.session.turns();
        // An agent can begin a turn by itself, after a command in the background.
        let said = |turn: usize| turns.get(turn).is_none_or(|turn| turn.prompt.is_some());
        let own = self.record.sources.range(parent.map_or(0, |p| p.turn)..);
        let own: Vec<_> = own.filter(|(turn, _)| said(**turn)).collect();
        let now = self.record.sources.values().next_back()?.after.as_ref();
        // An agent that ended before it said anything has no source.
        let whole = |from: usize, to: usize| {
            let mut between = turns.iter().take(to).skip(from);
            between.all(|turn| turn.state == TurnState::Finished(Outcome::Completed))
        };
        let last = own.len().checked_sub(1)?;
        let mut at = last;
        // A question changes nothing, and whoever stops a reply hasn't read what it did.
        while at > 0 {
            let then = own[at].1.kept.as_ref();
            let quiet = then
                .zip(now)
                .is_some_and(|(then, now)| then.same_files(now));
            if whole(*own[at - 1].0, *own[at].0) && !quiet {
                break;
            }
            at -= 1;
        }
        if at == 0 && parent.is_none() {
            return None;
        }
        let (turn, source) = own[at];
        // The last one of all can have got no answer.
        let newest = turns.iter().rposition(|turn| turn.prompt.is_some());
        let said = turns.get(*turn).and_then(|turn| turn.prompt.as_deref());
        Some(LookBack {
            kept: source.kept.clone()?,
            stores: self.archive.as_ref()?.kept_folder(),
            said: said.filter(|_| Some(*turn) != newest).map(named_after),
        })
    }

    /// Whether [`Self::last_kept`] has the last reply too.
    pub fn kept_last_reply(&self) -> bool {
        let last = self.record.sources.values().next_back();
        last.is_some_and(|last| last.after.is_some())
    }

    /// How the copy was after the last reply, or before the last prompt, or as the thread
    /// began if it has sent none. Nothing if that isn't known, because anything older lacks
    /// what was done since.
    pub fn last_kept(&self) -> Option<Kept> {
        let own = self.record.parent().map_or(0, |parent| parent.turn);
        match self.record.sources.range(own..).next_back() {
            Some((_, last)) => last.after.as_ref().or(last.kept.as_ref()).cloned(),
            None => self.record.began_with.clone(),
        }
    }

    /// Makes a deleted worktree again on its branch, with the files of [`Self::last_kept`],
    /// and sends nothing.
    pub fn recreate_folder(&mut self) -> Result<(), Refusal> {
        if self.record.side_chat().is_some() {
            return Err(Refusal::Failed(
                "Restore the worktree from the parent thread.".into(),
            ));
        }
        if self.busy() {
            return Err(Refusal::Busy);
        }
        let Some(target) = self.target() else {
            return Err(Refusal::NoWorktree);
        };
        let kept = self
            .last_kept()
            .zip(self.archive.as_ref().map(Archive::kept_folder));
        let pin = self.record.comparison.clone();
        let handoff = self.record.handoff_root.clone();
        self.make(None, move |stop| {
            let restore = match (&pin, handoff.as_deref()) {
                (Some(pin), _) => Some(git::Restore::Pinned(pin)),
                (None, Some(root)) => Some(git::Restore::Handoff(root)),
                (None, None) => kept
                    .as_ref()
                    .map(|(kept, stores)| git::Restore::Kept(kept, stores)),
            };
            git::recreate(&target, restore, stop)
        });
        Ok(())
    }

    fn make(
        &mut self,
        purpose: Option<Purpose>,
        make: impl FnOnce(&Stop) -> Result<Again, String> + Send + 'static,
    ) {
        let stop = Stop::default();
        self.clear_error();
        self.preparing = Some(Preparation::Creating(purpose, stop.clone()));
        self.changed();
        self.effects
            .push(Effect::Create(Box::new(move || make(&stop))));
    }

    /// The result of an [`Effect::Create`].
    pub fn created(&mut self, result: Result<Again, String>) {
        let Some(Preparation::Creating(purpose, stop)) = self.preparing.take() else {
            return;
        };
        match (result, &self.archive) {
            (
                Ok(Again {
                    tree,
                    without,
                    setup,
                }),
                Some(archive),
            ) => {
                let archive = archive.clone();
                self.direct_checkout = matches!(setup, Some(Ok(()))) && !stop.stopped();
                self.move_to(tree);
                self.error = without.map(|why| {
                    format!(
                        "The copy is back, with what was committed. The edits that weren’t \
                         committed didn’t come back. {why}"
                    )
                });
                let purpose = if stop.stopped() {
                    None
                } else if let Some(Err(why)) = setup {
                    self.unread_if_sent(&purpose);
                    self.fail_folder(format!(
                        "{why} The worktree was kept. Review it before continuing."
                    ));
                    None
                } else {
                    purpose
                };
                let reply = archive.save(&self.record, std::mem::take(&mut self.unsaved));
                self.last_save = std::time::Instant::now();
                self.dirty = false;
                self.preparing = Some(Preparation::Saving(purpose));
                self.effects.push(Effect::Record(reply));
            }
            // The user knows that they stopped it.
            (Err(_), _) if stop.stopped() => {}
            (Err(error), _) => {
                self.unread_if_sent(&purpose);
                self.fail_folder(error);
            }
            (Ok(_), None) => {}
        }
        self.changed();
    }

    /// The thread's new worktree is written down, or `result` says why not.
    pub(super) fn moved(&mut self, purpose: Option<Purpose>, result: Result<(), String>) {
        self.saved(result.clone());
        if let Err(error) = result {
            self.fail_folder(error);
        } else if let Some(purpose) = purpose {
            // A failure shows in `error`.
            let _ = self.check_workspace(purpose);
        }
        self.changed();
    }

    fn check_workspace(&mut self, purpose: Purpose) -> Result<(), Refusal> {
        if matches!(purpose, Purpose::Prompt(_)) && self.keeping.is_some() {
            self.preparing = Some(Preparation::WaitingForSnapshot(Some(purpose)));
            self.changed();
            return Ok(());
        }
        let Some(workspace) = self.workspace() else {
            return Err(
                self.fail_folder("Globe can’t find this thread’s copy of the project.".into())
            );
        };
        if self.save_error.is_some() {
            return Err(self.fail_folder("Save this thread before you go on in its copy.".into()));
        }
        // An agent changes files while it works, so only what is between two turns is
        // a state to go back to.
        let prompt = matches!(purpose, Purpose::Prompt(_)) && !self.replying();
        let stop = Stop::default();
        let stores = self.archive.as_ref().map(Archive::kept_folder);
        let slow = self.keeps_slowly();
        let keep = stores.filter(|_| prompt && !slow);
        let keep = keep.map(|stores| (stores, stop.clone()));
        // A terminal can open while the provider is acknowledging this prompt.
        if prompt {
            self.kept = slow.then(|| Err(git::TOO_SLOW.into()));
        }
        self.preparing = Some(Preparation::Checking(Some(purpose), stop));
        self.changed();
        self.effects.push(Effect::Check(
            workspace,
            keep,
            self.record.comparison.clone(),
        ));
        Ok(())
    }

    /// The result of an [`Effect::Check`].
    pub fn checked(
        &mut self,
        catalog: &Catalog,
        result: Result<Checked, Unusable>,
        kept: Option<Result<Kept, String>>,
    ) {
        let Some(Preparation::Checking(purpose, _)) = self.preparing.take() else {
            return;
        };
        let result = result.and_then(|place| {
            if let Some(fork) = self.record.repository_fork()
                && (place.path() != fork.destination.path()
                    || !fork.authorized(self)
                    || matches!(purpose, Some(Purpose::Prompt(_))) && !self.supervised()
                    || self.record.only_inherited() && (place.branch() != fork.branch.as_deref()
                        || place.head() != fork.head.as_deref()))
            {
                return Err(Unusable::Other("The reviewed repository or its access changed. Check Repositories before continuing.".into()));
            }
            if let Some(root) = &self.record.handoff_root
                && !self.record.worktree().is_some_and(|tree| place.matches_handoff(root, tree))
            {
                return Err(Unusable::Other("The handed-off checkout changed. Restore its original branch and commit before continuing.".into()));
            }
            Ok(place)
        });
        if let Ok(place) = &result {
            self.looked(place);
        }
        match (result, purpose) {
            (Ok(cwd), Some(Purpose::Folder)) => self.effects.push(Effect::Ready(cwd)),
            (Ok(cwd), Some(Purpose::Prompt(submission))) => {
                self.kept = kept.or(self.kept.take());
                // A failure shows in `error`.
                let _ = self.submit_in(catalog, cwd, *submission);
            }
            (Err(error), purpose) => {
                self.unread_if_sent(&purpose);
                if !self.busy() {
                    self.end_agent();
                }
                self.fail_folder(error.to_string());
                if matches!(error, Unusable::Gone(_)) {
                    self.gone = self.error.clone();
                }
            }
            _ => {}
        }
        // A reply can have ended well while a tool waited for this check.
        let _ = self.go_on(catalog);
        self.changed();
    }
}
