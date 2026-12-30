//! The folder a thread works in. Nothing starts before it has been checked.
use super::{Effect, Refusal, Thread, submission::Submission};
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
    Prompt(Submission),
    /// Something the owner opens, such as a terminal.
    Folder,
}

/// A step that takes time. It has no purpose once that was cancelled, or when
/// the user only asked for a worktree.
pub(super) enum Preparation {
    /// Reading the transcript that a prompt goes on from.
    Opening(Option<Submission>),
    /// Reading the transcript, because the last prompt in it goes out again at this
    /// time. See [`Thread::go_on_at`].
    OpeningFor(u64),
    /// Writing down a queued or a remote client's prompt before it goes anywhere.
    Recording(Option<Purpose>),
    Creating(Option<Purpose>, Stop),
    /// Writing down that the thread has a worktree, before anything runs there.
    Saving(Option<Purpose>),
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
            Self::Creating(_, stop) if stop.stopped() => Words::Stopping,
            Self::Creating(..) | Self::Saving(_) => Words::Copying,
            Self::Checking(_, stop) if stop.stopped() => Words::Stopping,
            Self::Checking(None, _) => Words::Finishing,
            Self::Checking(..) => Words::Checking,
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
            | Self::Checking(purpose, _) => matches!(purpose, Some(Purpose::Prompt(_))),
            Self::OpeningFor(_) => false,
            Self::Elsewhere(step) => step.has_prompt,
        }
    }

    /// Returns the prompt if nothing was written down about it yet.
    pub fn cancel(&mut self) -> Option<Submission> {
        match self {
            Self::Opening(submission) => return submission.take(),
            Self::Creating(purpose, stop) | Self::Checking(purpose, stop) => {
                stop.now();
                *purpose = None;
            }
            Self::Recording(purpose) | Self::Saving(purpose) => {
                *purpose = None;
            }
            Self::OpeningFor(_) => *self = Self::Opening(None),
            Self::Elsewhere(_) => {}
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

impl Thread {
    /// Whether the project was found in a Git repository that has a commit.
    /// Reads no disk.
    pub fn repository(&self) -> bool {
        self.repository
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
                || self.repository
                || find_repository(&self.record.project) == Found::Repository)
    }

    /// Whether the thread may still move to its own worktree, if it is in Git.
    pub fn can_branch(&self) -> bool {
        (self.record.unsent()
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
            // Before the first prompt, only the user can have changed something.
            None => self.repository && !self.record.unsent(),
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
            || login_shell::asking() && !self.needs_worktree()
        {
            self.check_workspace(purpose)?;
        } else if self.needs_worktree() {
            let branch = match &purpose {
                Purpose::Prompt(submission) => self.branch_for(&submission.entry().1.text),
                Purpose::Folder => self.default_branch(),
            };
            self.create_checkout(branch, None, Some(purpose))?;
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
        self.make(purpose, move |stop| {
            let start = match &pin {
                Some(pin) => git::Start::Pinned(pin),
                None => git::Start::Branch(base.as_deref()),
            };
            let tree = git::create(&project, &root, &branch, start, stop)?;
            Ok(Again {
                tree,
                without: None,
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
        // Whoever checks the folder now goes on with this.
        self.keep_later = self.preparing.is_some();
        if self.keep_later {
            return;
        }
        let turn = self.record.session.turns().len().checked_sub(1);
        let stores = self.archive.as_ref().map(Archive::kept_folder);
        if let Some(((target, stores), turn)) = self.target().zip(stores).zip(turn)
            && !self.keeps_slowly()
        {
            let stop = Stop::default();
            self.keeping = Some(stop.clone());
            self.effects.push(Effect::Keep(target, stores, turn, stop));
        }
    }

    /// The result of an [`Effect::Keep`]. It counts only until something else has begun
    /// there.
    pub(crate) fn kept_after(&mut self, turn: usize, kept: Result<Kept, String>) {
        self.keeping = None;
        let last = turn + 1 == self.record.session.turns().len() && !self.replying();
        if let Ok(kept) = kept
            && last
            && let Some(source) = self.record.sources.get_mut(&turn)
        {
            source.after = Some(kept);
            self.save();
            self.changed();
        }
    }

    /// What took too long once would hold up every prompt.
    fn keeps_slowly(&self) -> bool {
        let last = self.record.sources.values().next_back();
        last.is_some_and(|last| last.not_kept.as_deref() == Some(git::TOO_SLOW))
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
        self.make(None, move |stop| {
            let restore = match &pin {
                Some(pin) => Some(git::Restore::Pinned(pin)),
                None => kept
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
            (Ok(Again { tree, without }), Some(archive)) => {
                let archive = archive.clone();
                self.move_to(tree);
                self.error = without.map(|why| {
                    format!(
                        "The copy is back, with what was committed. The edits that weren’t \
                         committed didn’t come back. {why}"
                    )
                });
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
        // Two at once would write to the same store, and this one is newer.
        if keep.is_some()
            && let Some(older) = self.keeping.take()
        {
            older.now();
        }
        let keep = keep.map(|stores| (stores, stop.clone()));
        self.kept = (prompt && slow).then(|| Err(git::TOO_SLOW.into()));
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
        if let Ok(place) = &result {
            self.looked(place);
        }
        match (result, purpose) {
            (Ok(cwd), Some(Purpose::Folder)) => self.effects.push(Effect::Ready(cwd)),
            (Ok(cwd), Some(Purpose::Prompt(submission))) => {
                self.kept = kept.or(self.kept.take());
                // A failure shows in `error`.
                let _ = self.submit_in(catalog, cwd, submission);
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
        if self.keep_later && !self.busy() {
            self.keep_after();
        }
        self.changed();
    }
}
