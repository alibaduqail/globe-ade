//! One thread: its record, its agent, the prompts that wait and the rules for
//! all of them.
//!
//! [`Thread`] is a synchronous state machine. It never waits and never draws. Its
//! owner calls its operations, then carries out what [`Thread::take_effects`]
//! returns and feeds the results back.

use crate::{
    accounts::Provider,
    archive::{Archive, Saving},
    history::{Delivered, Delivery, Record, Source, millis},
    models::{Catalog, Model},
    store::{Row, Unopened},
    usage::Entry,
};
use checkout::Purpose;
use globe_core::{
    git::{
        Again, Checked, Kept, Stop, Target, Workspace,
        github::{Checks, PullRequest, Stage},
    },
    readable,
    runtime::{ACCOUNTS, Permissions, Runtime, Settings, Update},
    session::{
        BlockId, Command, Decision, Event, Grant, Outcome, Picture, Session, Status, Turn,
        TurnState,
    },
    usage::{Limits, Spent},
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

mod action;
mod checkout;
pub(crate) mod far;
mod grants;
mod log;
mod message;
mod mirror;
mod outfit;
mod permissions;
mod prompts;
mod queue;
mod requests;
mod selection;
mod submission;

pub use action::{Acted, Action, Done};
pub use checkout::LookBack;
use checkout::Preparation;
pub(crate) use checkout::branch_name;
#[cfg(feature = "test-support")]
pub use checkout::disk_lookups;
use far::Far;
pub use log::{Change, TurnHeader};
pub use message::{Message, counted};
pub(crate) use message::{opening, with_pictures};
pub(crate) use mirror::Live;
pub use outfit::Outfit;
pub use queue::Queue;
pub(crate) use requests::denial;
pub use requests::{Reply, said_against};
use submission::Submission;

/// The longest that text an agent sent stays only in memory. It leaves time for
/// the save, so that a crash loses at most 2 s of it.
const SAVE_EVERY: Duration = Duration::from_millis(1500);

/// What the agent is doing, or how its last turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Preparing(&'static str),
    Running,
    Waiting,
    Stopping,
    Error,
    Failed,
    /// The agent's process ended before the reply did.
    CutOff,
    Stopped,
    /// The reply is over, and something it started still runs.
    Background,
    Done,
    /// A new thread with unsent text.
    Draft,
    New,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Preparing(step) => step,
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::Stopping => "Stopping",
            Self::Error => "Error",
            Self::Failed => "Failed",
            Self::CutOff => "Cut off",
            Self::Stopped => "Stopped",
            Self::Background => "In background",
            Self::Done => "Done",
            Self::Draft => "Draft",
            Self::New => "New",
        }
    }
}

/// What a list of threads shows about one of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary<'a> {
    pub title: Cow<'a, str>,
    pub branch: Option<Cow<'a, str>>,
    pub state: State,
    pub pinned: bool,
    pub settled: bool,
    /// Unsent text puts a new thread at the top of the list.
    pub drafted: bool,
    /// An empty new thread. The list leaves it out, and opening another
    /// thread drops it.
    pub vacant: bool,
    pub unread: bool,
    pub needs_attention: bool,
    pub busy: bool,
    /// Busy, or with something in the background that ends with the agent.
    pub at_work: bool,
    /// A command of Run is running. Only the screen that runs it can say so.
    pub commands: bool,
    pub can_settle: bool,
    /// What it asks, the step it is on or why its last reply failed.
    pub note: Option<Cow<'a, str>>,
    /// A thread that has started holds text the user has not sent.
    pub unsent: bool,
    /// How many prompts wait for a reply to end, or for the user.
    pub queued: usize,
    /// The last save failed, so quitting would lose what is new in it.
    pub unsaved: bool,
    /// They go out only once the user says so.
    pub paused: bool,
    /// Since when it has waited for an answer, in milliseconds since 1970.
    pub asked_ms: Option<u64>,
    /// When they go out by themselves, in milliseconds since 1970.
    pub goes_on_ms: Option<u64>,
    /// How many files of its copy aren't in the project yet, as far as Globe knows.
    pub outside: usize,
    /// The pull request of its branch, as far as Globe knows. One that was merged counts
    /// only while it has all of the thread's work.
    pub pull: Option<Cow<'a, PullRequest>>,
    /// Some of the work isn't in the pull request.
    pub beyond: bool,
    /// See [`Record::updated_ms`].
    pub used_ms: u64,
    pub model: Cow<'a, Model>,
    /// Its agent never asks before it does something.
    pub bypass: bool,
}

/// Where a search finds what was said in a thread.
pub enum Transcript {
    Here(Box<Session>),
    Saved(Unopened),
}

impl Transcript {
    /// Slow for a long one that is only on disk.
    pub fn read(self) -> Result<Session, String> {
        match self {
            Self::Here(session) => Ok(*session),
            Self::Saved(transcript) => transcript.peek(),
        }
    }
}

/// What is worth telling a user who looks elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    Waiting,
    Failed,
    CutOff,
    Done,
}

impl Alert {
    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Needs you",
            Self::Failed => "Failed",
            Self::CutOff => "Cut off",
            Self::Done => "Finished",
        }
    }
}

impl Summary<'_> {
    /// What to say about a thread that was like `before`, if anything.
    pub fn alert(&self, before: &Summary) -> Option<Alert> {
        if self.needs_attention {
            return (!before.needs_attention).then_some(Alert::Waiting);
        }
        // It was to go on by itself, and nothing went out.
        let missed = before.goes_on_ms.is_some() && self.goes_on_ms.is_none();
        if missed && !self.at_work && self.unread && self.state == State::Error {
            return Some(Alert::Failed);
        }
        if !before.at_work || self.at_work || !self.unread {
            return None;
        }
        match self.state {
            State::Error | State::Failed => Some(Alert::Failed),
            State::CutOff => Some(Alert::CutOff),
            State::Done => Some(Alert::Done),
            _ => None,
        }
    }

    pub fn open(&self) -> bool {
        !self.settled
    }

    /// Nothing holds it up any more, and the project lacks some of its work. What has a
    /// pull request goes on there, unless its checks failed.
    pub fn to_review(&self) -> bool {
        let there = |pull: &PullRequest| match pull.stage {
            Stage::Merged => true,
            Stage::Closed => false,
            Stage::Draft | Stage::Open => !self.beyond && !matches!(pull.checks, Checks::Failed(_)),
        };
        let there = self.pull.as_deref().is_some_and(there);
        self.outside > 0 && self.open() && !self.at_work && !self.needs_attention && !there
    }

    pub fn into_owned(self) -> Summary<'static> {
        Summary {
            title: self.title.into_owned().into(),
            branch: self.branch.map(|branch| branch.into_owned().into()),
            note: self.note.map(|note| note.into_owned().into()),
            pull: self.pull.map(|pull| Cow::Owned(pull.into_owned())),
            model: Cow::Owned(self.model.into_owned()),
            ..self
        }
    }
}

/// Why an operation did nothing, or could not finish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    Settled,
    /// A reply, a stop or a worktree step is in the way.
    Busy,
    /// The owner is holding prompts back. See [`Thread::set_held`].
    Held,
    Empty,
    /// No reply is running.
    Idle,
    Stopping,
    /// An answer is already on its way.
    Answering,
    /// The request was answered, withdrawn or replaced.
    NotOpen,
    /// A question still needs a choice.
    Unanswered,
    NothingQueued,
    /// The first queued prompt is on its way.
    Sending,
    Paused,
    /// There is nothing in the thread, not even text.
    Unsent,
    /// The thread has started, and only the computer changes this now.
    Sent,
    /// The model, effort or permissions are no longer what the prompt was written under.
    SettingsChanged,
    /// The conversation has moved on since the offer was made.
    Outdated,
    /// The thread has its own folder already, or is not in Git.
    NoWorktree,
    /// Something went wrong. [`Thread::error`] shows the same words.
    Failed(String),
    /// A remote client's prompt could not be written down, so it was not sent.
    Unsaved,
    /// A remote client's prompt may or may not have reached the agent.
    Unknown,
    /// The thread is on another computer, and only that one can do this.
    Elsewhere,
}

/// What the owner of a thread has to do after calling it, in this order.
#[must_use]
pub enum Effect {
    /// What [`Thread::summary`] reports, or what is on screen, may differ.
    Changed,
    /// The thread took the text it was given. When `queued`, it now waits in the
    /// queue, so it is no longer a draft. Otherwise keep it until [`Effect::Sent`].
    Taken { queued: bool },
    /// The agent has this prompt, which did not wait in the queue.
    Sent(Message),
    /// The agent has a decline with this message. See [`denial`].
    Declined(String),
    /// A new agent. Feed what it says to [`Thread::receive`] while
    /// [`Thread::agent`] still returns this number, and drop the rest.
    Agent(u64, async_channel::Receiver<Update>),
    /// Run [`Archive::open`] off the owner's thread, then call [`Thread::opened`].
    Open(Archive, Unopened),
    /// The transcript is here now, or an error says why not.
    Opened,
    /// Off the owner's thread, run [`git::keep`] with these stores if there are any, and
    /// then [`Workspace::check`], because a program starts there next. Then call
    /// [`Thread::checked`].
    ///
    /// [`git::keep`]: globe_core::git::keep
    Check(Workspace, Option<(PathBuf, Stop)>),
    /// Off the owner's thread, run [`git::keep`] with these stores, and then call
    /// [`Thread::kept_after`] for this turn.
    ///
    /// [`git::keep`]: globe_core::git::keep
    Keep(Target, PathBuf, usize, Stop),
    /// Call [`Thread::time_is_up`] at this time, in milliseconds since 1970.
    Wait(u64),
    /// Run this off the owner's thread, however long it takes, then call
    /// [`Thread::created`].
    Create(Box<dyn FnOnce() -> Result<Again, String> + Send>),
    /// Run [`Workspace::check`] off the owner's thread. If the folder is fine,
    /// call [`Thread::looked`].
    Look(Workspace),
    /// Call [`Engine::count_outside`](crate::engine::Engine::count_outside) for this
    /// project.
    Count(PathBuf),
    /// Wait for the save, then call [`Thread::saved`].
    Save(async_channel::Receiver<Result<(), String>>),
    /// Wait for the save, then call [`Thread::recorded`].
    Record(async_channel::Receiver<Result<(), String>>),
    /// The thread changed folder. Close whatever still runs in the old one.
    Moved,
    /// The folder is checked, as [`Thread::open_folder`] asked.
    Ready(Checked),
    /// How much of the user's plan with this provider is used.
    Limits(Provider, Limits),
}

struct Agent {
    id: u64,
    model: Model,
    settings: Settings,
    /// Gone once [`Thread::halt`] ended the process.
    runtime: Option<Runtime>,
    /// What it no longer asks about. See [`Thread::allowed`].
    allowed: Vec<Grant>,
    /// The thread's permissions changed while it held a grant, so it ends as
    /// soon as it has no reply to finish.
    forget: bool,
    updates: async_channel::Receiver<Update>,
}

/// A remote client's prompt that has not started its turn yet.
struct Flight {
    id: String,
    asked: Delivered,
    /// The agent's writer has it.
    handed: bool,
}

pub struct Thread {
    record: Record,
    flight: Option<Flight>,
    /// What became of a remote client's prompt, until its owner takes it.
    delivered: Option<(String, Result<Delivered, Refusal>)>,
    /// Kept once a client has watched this thread.
    log: Option<log::Log>,
    default_model: Model,
    /// Whether the project's own instructions reach the agent. None until the
    /// user has said.
    instructions: Option<bool>,
    archive: Option<Archive>,
    agent: Option<Agent>,
    /// Numbers the agents, so that what an old one still says can be told apart.
    agents: u64,
    pending: Option<Command>,
    stopping: bool,
    /// The transcript is being read.
    opening: bool,
    preparing: Option<Preparation>,
    /// Whether the project was found in a Git repository.
    repository: bool,
    held: bool,
    /// Its engine is being replaced, so it takes no new prompt.
    retiring: bool,
    /// What went wrong with the agent, its folder or a prompt.
    error: Option<String>,
    /// The error that says the worktree is gone. See [`Thread::folder_gone`].
    gone: Option<String>,
    /// The project is a repository without a commit.
    no_commit: bool,
    /// Something to tell the user that has nothing to do with the agent, so it
    /// neither holds the queue nor counts as a failure of the thread.
    notice: Option<String>,
    save_error: Option<String>,
    dirty: bool,
    /// The events since the last save.
    unsaved: Vec<Row>,
    last_save: Instant,
    executable: Option<PathBuf>,
    outfit: Option<Arc<dyn Outfit>>,
    /// The version of the project memory that the prompt on its way brings.
    given: Option<String>,
    effects: Vec<Effect>,
    /// The provider refused to resume the session in the last source.
    lost: bool,
    /// The events applied since a linked window last heard, while one does.
    tap: Option<Vec<Event>>,
    /// Present in a copy of a thread on another computer.
    far: Option<Box<Far>>,
    /// How the copy was before the prompt that is on its way, or why nobody knows.
    kept: Option<Result<Kept, String>>,
    /// Stops what [`Effect::Keep`] does.
    keeping: Option<Stop>,
    /// A reply ended while something else was under way in the folder.
    keep_later: bool,
    /// The commit of the base branch that [`Record::outside`] was counted against.
    counted_at: Option<String>,
    /// It was on this until a Codex model was chosen, which can't do it.
    lost_to_codex: Option<Permissions>,
    /// See [`Summary::asked_ms`].
    asked_ms: Option<u64>,
    /// The time at which the queue was to go on, after a change of the selection or
    /// settling took it away.
    taken_time: Option<u64>,
    /// The model whose limit the user told the thread to wait for, and when that starts
    /// again. Another one can have a limit of its own, or none.
    limited_until: Option<(Model, u64)>,
}

// An owner on any OS thread can hold one.
const _: fn() = || {
    fn send<T: Send>() {}
    send::<Thread>();
};

impl Thread {
    /// Costs nothing: no disk, no process. Every saved thread is one of these.
    pub fn new(record: Record, archive: Option<Archive>, default_model: Model) -> Self {
        let mut thread = Self {
            repository: record.worktree().is_some(),
            record,
            default_model,
            instructions: None,
            archive,
            agent: None,
            agents: 0,
            pending: None,
            stopping: false,
            opening: false,
            preparing: None,
            held: false,
            retiring: false,
            error: None,
            gone: None,
            no_commit: false,
            notice: None,
            save_error: None,
            dirty: false,
            unsaved: Vec::new(),
            last_save: Instant::now(),
            executable: None,
            outfit: None,
            given: None,
            effects: Vec::new(),
            lost: false,
            flight: None,
            delivered: None,
            log: None,
            tap: None,
            far: None,
            kept: None,
            keeping: None,
            keep_later: false,
            counted_at: None,
            lost_to_codex: None,
            asked_ms: None,
            taken_time: None,
            limited_until: None,
        };
        thread.drop_what_codex_lacks();
        // Nothing may start because Globe does, so a time that has passed is over.
        match thread.record.goes_on_ms {
            Some(at) if at > millis(SystemTime::now()) => {
                thread.limited_until = Some((thread.choice().clone(), at));
                thread.effects.push(Effect::Wait(at));
            }
            Some(_) => thread
                .missed("This was to continue while Globe wasn’t running. Press Resume to go on."),
            None => {}
        }
        thread
    }

    /// The transcript for a search, which changes nothing: what is here, or where
    /// to read it.
    pub fn transcript(&self) -> Transcript {
        match &self.archive {
            Some(archive) if !self.record.opened() => {
                Transcript::Saved(archive.unopened(&self.record))
            }
            _ => Transcript::Here(Box::new(self.record.session.clone())),
        }
    }

    pub(crate) fn archive(&self) -> Option<&Archive> {
        self.archive.as_ref()
    }

    /// Reads the transcript, unless it is here already.
    pub fn open_transcript(&mut self) {
        if let Some(archive) = &self.archive
            && !self.record.opened()
            && !self.opening
        {
            self.opening = true;
            let transcript = archive.unopened(&self.record);
            self.effects.push(Effect::Open(archive.clone(), transcript));
        }
    }

    /// The result of an [`Effect::Open`].
    pub fn opened(&mut self, catalog: &Catalog, result: Result<Session, String>) {
        self.opening = false;
        let mut later = None;
        let waiting = match self.preparing.take() {
            Some(Preparation::Opening(waiting)) => {
                self.changed();
                waiting
            }
            Some(Preparation::OpeningFor(at_ms)) => {
                self.changed();
                later = Some(at_ms);
                None
            }
            other => {
                self.preparing = other;
                None
            }
        };
        match result {
            Ok(session) => {
                self.record.open_with(session);
                if let Some(submission) = waiting {
                    // A failure shows in `error`.
                    let _ = self.send_prompt(catalog, submission);
                }
                if let Some(at_ms) = later
                    && self.go_on_at(catalog, at_ms, true).is_err()
                {
                    self.missed("There is no message here that could go out again.");
                }
            }
            Err(error) => {
                if let Some(submission) = waiting {
                    self.refuse(submission, Refusal::Failed(error.clone()));
                }
                self.fail_folder(error);
            }
        }
        // By itself this changes nothing that a list shows.
        self.effects.push(Effect::Opened);
    }

    /// Tells a remote client that its prompt did not go.
    fn refuse(&mut self, submission: Submission, why: Refusal) {
        if let Some((id, _)) = submission.id {
            self.delivered = Some((id, Err(why)));
        }
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    fn changed(&mut self) {
        self.effects.push(Effect::Changed);
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }

    pub fn record(&self) -> &Record {
        &self.record
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref().or(self.notice.as_deref())
    }

    /// Whether what went wrong is mended where agents are installed and signed in.
    pub fn needs_accounts(&self) -> bool {
        // The accounts of another computer are set up there.
        if self.far.is_some() {
            return false;
        }
        let names_it = |error: &str| error.contains(ACCOUNTS);
        self.error().is_some_and(names_it)
            || !self.busy()
                && matches!(self.record.last_turn(), Some(TurnState::Finished(Outcome::Failed { errors }))
                    if errors.iter().any(|error| names_it(error)))
    }

    /// The provider can no longer resume this thread's session, so only a
    /// fresh start gets a reply.
    pub fn session_lost(&self) -> bool {
        self.lost
    }

    fn lost_message(&self, model: &Model) -> String {
        format!(
            "{} can't resume this session. Start fresh to go on.",
            model.provider.name()
        )
    }

    /// Shows a failure of something done for this thread, such as reading its files.
    pub fn report(&mut self, notice: String) {
        self.notice = Some(notice);
    }

    pub fn clear_error(&mut self) {
        self.error = None;
        self.notice = None;
    }

    /// The last save failed.
    /// Why the last save failed. What is new since the one before is only in memory.
    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn pending(&self) -> Option<&Command> {
        self.pending.as_ref()
    }

    pub fn stopping(&self) -> bool {
        self.stopping
    }

    /// The number of the running agent. See [`Effect::Agent`].
    pub fn agent(&self) -> Option<u64> {
        self.agent.as_ref().map(|agent| agent.id)
    }

    /// The worktree step under way, in words.
    pub fn preparing(&self) -> Option<&'static str> {
        self.preparing.as_ref().map(Preparation::label)
    }

    /// Holds back new and queued prompts, for as long as the owner shows
    /// something that could change where they go.
    pub fn set_held(&mut self, held: bool) {
        self.held = held;
    }

    pub(crate) fn default_model(&self) -> &Model {
        &self.default_model
    }

    pub(crate) fn held(&self) -> bool {
        self.held || self.retiring
    }

    /// Refuses new prompts from now on, queued ones too.
    pub(crate) fn retire(&mut self) {
        self.retiring = true;
    }

    pub fn settled(&self) -> bool {
        self.record.settled
    }

    pub fn open(&self) -> bool {
        !self.settled()
    }

    pub fn vacant(&self) -> bool {
        self.record.vacant() && !self.busy() && !self.exists_elsewhere()
    }

    fn needs_attention(&self) -> bool {
        !self.stopping
            && self.pending.is_none()
            && match &self.far {
                Some(far) => far.attention,
                None => self.record.session.status() == Status::WaitingOnUser,
            }
    }

    /// Whether a prompt has to wait.
    pub fn busy(&self) -> bool {
        self.preparing.is_some() || self.stopping || self.replying()
    }

    fn replying(&self) -> bool {
        self.pending.is_some()
            || match &self.far {
                Some(far) => far.active(),
                None => self.record.session.turn_open(),
            }
    }

    /// Whether ending the agent now would end more than an idle process. A
    /// prompt need not wait for what runs in the background.
    pub fn at_work(&self) -> bool {
        self.busy() || self.left_running()
    }

    /// A task or a request that no turn has to be open for.
    fn left_running(&self) -> bool {
        let session = &self.record.session;
        !(session.background().is_empty() && session.requests().is_empty())
    }

    /// Ends the agent and all that it left running, which no process is left to
    /// tell of.
    fn end_agent(&mut self) {
        if let Some(agent) = self.agent.take()
            && self.left_running()
        {
            drop(agent.runtime);
            self.record_event(Event::ProcessExited { code: None }, &agent.model);
        }
    }

    fn pull(&self) -> Option<&PullRequest> {
        let pull = self.record.pull.as_ref();
        pull.filter(|pull| pull.open() || !self.record.beyond)
    }

    pub fn summary(&self) -> Summary<'_> {
        Summary {
            title: self.record.heading(),
            branch: self.branch_name().map(Cow::from),
            state: self.state(),
            pinned: self.record.pinned,
            settled: self.settled(),
            drafted: self.record.drafted()
                && self.open()
                && !self.busy()
                && !self.exists_elsewhere(),
            vacant: self.vacant(),
            unread: self.record.unread,
            needs_attention: self.needs_attention(),
            busy: self.busy(),
            at_work: self.at_work(),
            commands: false,
            bypass: self.record.permissions == globe_core::runtime::Permissions::Bypass,
            can_settle: self.can_settle(),
            note: self.note(),
            unsent: !self.record.unsent() && self.record.has_draft(),
            queued: self.record.queue.len(),
            unsaved: self.save_error.is_some(),
            paused: self.record.queue.paused() && self.record.goes_on_ms.is_none(),
            asked_ms: self.asked_ms,
            goes_on_ms: self.record.goes_on_ms,
            outside: self.outside(),
            pull: self.pull().map(Cow::Borrowed),
            beyond: self.record.beyond,
            used_ms: self.record.updated_ms,
            model: Cow::Borrowed(self.active_choice()),
        }
    }

    /// See [`Summary::note`].
    fn note(&self) -> Option<Cow<'_, str>> {
        if let Some(step) = self.preparing() {
            return Some(step.into());
        }
        let session = &self.record.session;
        let status = session.status();
        let asked = session.requests().first();
        let asked = asked.filter(|_| status == Status::WaitingOnUser && self.pending.is_none());
        if let Some(request) = asked {
            let folder = self.working_directory();
            return Some(readable::headline(&request.ask, &[&folder]).into());
        }
        if self.replying() {
            if let Some(retry) = session.retry() {
                return Some(retry.reason.as_str().into());
            }
            // The turns of a copy may be old, or not here.
            if !self.current() {
                return None;
            }
            let open = |turn: &&Arc<Turn>| !matches!(turn.state, TurnState::Finished(_));
            let Some(turn) = session.turns().iter().rev().take_while(open).last() else {
                return Some("Starting".into());
            };
            let folder = self.working_directory();
            return Some(readable::step(turn, &[&folder]).into());
        }
        if let Some(error) = &self.error {
            return Some(readable::line(error).into());
        }
        if self.save_error.is_some() {
            return Some("Couldn’t save this thread".into());
        }
        if let Some(task) = session.background().first() {
            return Some(readable::line(&task.description).into());
        }
        let last = self.record.last_turn();
        match last.filter(|_| !self.record.only_inherited()) {
            Some(TurnState::Finished(Outcome::Failed { errors })) => Some(match errors.first() {
                Some(error) => readable::line(error).into(),
                None => "The reply failed".into(),
            }),
            Some(TurnState::Finished(Outcome::Abandoned)) => {
                let reason = self.record.cut_off_reason();
                Some(reason.unwrap_or("The reply was cut off").into())
            }
            _ => None,
        }
    }

    pub fn state(&self) -> State {
        if let Some(step) = self.preparing() {
            return State::Preparing(step);
        }
        if self.stopping {
            return State::Stopping;
        }
        if self.pending.is_some() {
            return State::Running;
        }
        if let Some(far) = &self.far {
            return self.far_state(far);
        }
        match self.record.session.status() {
            Status::WaitingOnUser => State::Waiting,
            Status::Working => State::Running,
            Status::Interrupting => State::Stopping,
            _ if self.error.is_some() || self.save_error.is_some() => State::Error,
            // How another thread ended says nothing about this one.
            _ if self.record.only_inherited() => State::Done,
            status => match self.record.last_turn() {
                Some(TurnState::Finished(Outcome::Failed { .. })) => State::Failed,
                _ if status == Status::Background => State::Background,
                Some(TurnState::Finished(Outcome::Completed)) => State::Done,
                Some(TurnState::Finished(Outcome::Abandoned)) => State::CutOff,
                Some(_) => State::Stopped,
                None if self.record.drafted() => State::Draft,
                None => State::New,
            },
        }
    }

    pub fn toggle_pin(&mut self) -> Result<(), Refusal> {
        if self.settled() {
            return Err(Refusal::Settled);
        }
        if self.preparing.is_some() {
            return Err(Refusal::Busy);
        }
        self.record.pinned = !self.record.pinned;
        self.save();
        self.changed();
        Ok(())
    }

    /// Returns whether there was anything unread.
    pub fn mark_read(&mut self) -> bool {
        let unread = std::mem::take(&mut self.record.unread);
        if unread {
            self.save();
        }
        unread
    }

    pub fn rename(&mut self, name: &str) -> Result<(), Refusal> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Refusal::Empty);
        }
        self.record.title = name.chars().take(120).collect();
        self.save();
        self.changed();
        Ok(())
    }

    /// Drafts too, but not a new thread that holds nothing yet, not even in its copy.
    pub fn can_settle(&self) -> bool {
        (self.exists_elsewhere()
            || self.far.is_none() && (!self.record.bare() || self.outside() > 0))
            && !self.at_work()
    }

    /// Settles the thread, or reopens it.
    pub fn toggle_settled(&mut self) -> Result<(), Refusal> {
        if !self.can_settle() {
            return Err(match self.at_work() {
                true => Refusal::Busy,
                false => Refusal::Unsent,
            });
        }
        if self.settled() {
            self.record.touch();
            self.bring_time_back();
        } else {
            self.settle();
        }
        self.save();
        self.changed();
        Ok(())
    }

    /// Settles a thread that nobody has used for a week, or a new one that has
    /// a worktree and no text. One with something left to do or to read stays, or
    /// it would be gone from view for the one person who has to go on with it.
    /// `in_use` is the owner's reason to keep it, such as
    /// an open terminal. This skips the save, because the next
    /// launch reaches the same answer. Returns whether it did.
    pub fn settle_if_idle(&mut self, now_ms: u64, in_use: bool) -> bool {
        let idle = self.would_settle(now_ms, in_use);
        if idle && !self.counted() {
            // The next check has the answer.
            self.look();
            return false;
        }
        if idle {
            self.settle();
        }
        idle
    }

    /// What [`Thread::settle_if_idle`] would do.
    pub fn would_settle(&self, now_ms: u64, in_use: bool) -> bool {
        let merged = self.pull().is_some_and(|pull| pull.stage == Stage::Merged);
        self.open()
            && (self.record.bare() || self.record.idle(now_ms))
            && !self.at_work()
            && !self.record.unread
            && !self.record.unfinished()
            && !in_use
            && !self.record.has_draft()
            && self.record.queue.is_empty()
            // Nobody would think of it again.
            && (self.outside() == 0 || merged)
    }

    fn settle(&mut self) {
        // The next prompt starts a new process and resumes the same session.
        self.agent = None;
        self.taken_time = self.record.goes_on_ms.take();
        self.record.unread = false;
        self.record.settled = true;
    }

    /// Keeps what is in the composer. Returns whether it changed, and then the
    /// owner calls [`Thread::save_if_dirty`] once typing pauses.
    pub fn keep_draft(&mut self, message: impl Into<Message>) -> bool {
        let message = message.into();
        if self.record.draft_message() == message {
            return false;
        }
        self.record.set_draft(message);
        // A prompt reopens a thread that has started. Before that, any edit does.
        if self.record.unsent() {
            self.record.settled = false;
        }
        self.dirty = true;
        true
    }

    /// Where the files of this thread's pictures are, if Globe can save any.
    pub fn pictures_folder(&self) -> Option<PathBuf> {
        let archive = self.archive.as_ref()?;
        Some(archive.pictures_folder(&self.record))
    }

    /// Where what the user pasted is, if it was too long for the composer.
    pub fn pasted_folder(&self) -> Option<PathBuf> {
        Some(self.pictures_folder()?.with_file_name("pasted"))
    }

    /// Deletes the file of a picture that the user took out again, unless a
    /// message still shows it.
    pub fn discard(&mut self, picture: &Picture) {
        let record = &self.record;
        let queued = record.queue.prompts().map(|(_, message)| &message.pictures);
        let sent = record.session.turns().iter().map(|turn| &turn.pictures);
        let mut kept = queued.chain(sent).chain([&record.draft_pictures]);
        // One on its way is in none of these, and a transcript that isn't here can't say.
        let known = record.opened() && self.preparing.is_none() && self.pending.is_none();
        if known
            && !kept.any(|pictures| pictures.contains(picture))
            && let Some(archive) = &self.archive
            && let Some(file) = picture.path(&archive.pictures_folder(record))
        {
            archive.delete(file);
        }
    }

    /// New threads have no history entry until the first save. A persistent
    /// group needs the thread ID even when the composer still holds a draft.
    pub fn remember(&mut self) {
        if self.record.unsent() && self.preparing.is_none() {
            self.save();
        }
    }

    pub fn save(&mut self) {
        if let Some(reply) = self.store() {
            self.effects.push(Effect::Save(reply));
        }
    }

    /// Saves, for a caller that has to know when it is on the disk.
    pub(crate) fn store(&mut self) -> Option<Saving> {
        self.last_save = Instant::now();
        self.dirty = false;
        let archive = self.archive.as_ref()?;
        Some(archive.save(&self.record, std::mem::take(&mut self.unsaved)))
    }

    /// When what isn't saved yet has to be.
    pub(crate) fn save_due(&self) -> Option<Instant> {
        self.dirty.then(|| self.last_save + SAVE_EVERY)
    }

    pub fn save_if_dirty(&mut self) {
        if self.dirty {
            self.save();
        }
    }

    /// The result of an [`Effect::Save`]. What couldn't be written is due again, and
    /// goes with the next save whether or not more has happened by then.
    pub fn saved(&mut self, result: Result<(), String>) {
        let error = result.err();
        self.dirty |= error.is_some();
        if self.save_error != error {
            self.save_error = error;
            self.changed();
        }
    }

    /// The provider's session can go on from here.
    fn reached(&mut self, place: String) {
        if let Some(source) = self.record.sources.values_mut().next_back() {
            source.reached = Some(place);
            self.dirty = true;
        }
    }

    fn record_event(&mut self, event: Event, model: &Model) {
        if let Event::TurnStarted {
            session,
            model: resolved,
            ..
        } = &event
        {
            let index = self
                .record
                .session
                .turns()
                .iter()
                .position(|turn| !matches!(turn.state, TurnState::Finished(_)))
                .unwrap_or(self.record.session.turns().len());
            // The CLI can say twice that a turn begins.
            let before = self.record.sources.remove(&index).unwrap_or_default();
            let (kept, not_kept) = match self.kept.take() {
                Some(Ok(kept)) => (Some(kept), None),
                Some(Err(why)) => (None, Some(why)),
                None => (before.kept, before.not_kept),
            };
            self.record.sources.insert(
                index,
                Source {
                    model: model.clone(),
                    session: Some(session.clone()),
                    resolved: resolved.clone(),
                    at_ms: before.at_ms.or(Some(millis(SystemTime::now()))),
                    reached: before.reached,
                    kept,
                    not_kept,
                    after: None,
                },
            );
            // Not when the prompt went out: Codex can still refuse it unread.
            if let Some(version) = self.given.take() {
                self.record.memory = Some(version);
            }
        }
        if let Event::Sent(Command::Prompt(text)) = &event {
            if self.record.unsent() && self.record.untitled() {
                self.record.name_after(text);
            }
            // What was written since then is still unsent.
            if let Some(since) = self.prompt(text).since(&self.record.draft_message()) {
                self.record.set_draft(since);
            }
        }
        if matches!(
            event,
            Event::Sent(Command::Prompt(_)) | Event::TurnFinished { .. }
        ) {
            self.record.touch();
        }
        if matches!(event, Event::Sent(Command::Prompt(_))) {
            self.record_turn();
        }
        if event == Event::TurnUnprompted {
            self.move_deliveries();
        }
        let before = self
            .log
            .as_ref()
            .map(|_| log::Before::new(&event, &self.record.session));
        if let Some(tap) = &mut self.tap {
            tap.push(event.clone());
        }
        if self.archive.is_some() {
            let seq = self.record.session.event_count();
            self.unsaved.push(Row::new(seq, event.clone()));
        }
        self.record.session.apply(event);
        let waits = self.record.session.status() == Status::WaitingOnUser;
        let now = || millis(SystemTime::now());
        self.asked_ms = waits.then(|| self.asked_ms.unwrap_or_else(now));
        if let (Some(log), Some(before)) = (&mut self.log, before) {
            log.push(before, &self.record.session);
        }
        // An unsent draft may still be waiting for its save.
        self.dirty |= !self.record.unsent();
    }

    /// The prompt whose event is at hand. Its pictures came with the one before.
    fn prompt(&self, text: &str) -> Message {
        Message {
            text: text.to_owned(),
            pictures: self.record.session.attached().to_vec(),
        }
    }

    /// Notes which turn a remote client's prompt started.
    fn record_turn(&mut self) {
        let Some(flight) = self.flight.take() else {
            return;
        };
        let turn = self.record.session.turns().len();
        let found = self
            .record
            .deliveries
            .iter_mut()
            .find(|d| d.id == flight.id);
        if let Some(delivery) = found {
            delivery.turn = Some(turn);
        }
        self.delivered = Some((flight.id, Ok(flight.asked)));
    }

    /// The running turn is about to give its prompt to the one after it.
    fn move_deliveries(&mut self) {
        let turns = self.record.session.turns();
        let open = |turn: &TurnState| !matches!(turn, TurnState::Finished(_));
        let Some(running) = turns.iter().position(|turn| open(&turn.state)) else {
            return;
        };
        if turns[running].prompt.is_some() {
            for delivery in &mut self.record.deliveries {
                delivery.turn = delivery
                    .turn
                    .map(|turn| turn + usize::from(turn >= running));
            }
        }
    }

    /// The first half of a remote client's prompt: nothing goes out until its
    /// change id is on disk, so that the same id never sends twice.
    fn record_delivery(
        &mut self,
        id: String,
        asked: Delivered,
        purpose: Purpose,
    ) -> Result<(), Refusal> {
        if self.archive.is_none() {
            self.delivered = Some((id, Err(Refusal::Unsaved)));
        } else {
            self.record.deliveries.push(Delivery {
                id: id.clone(),
                turn: None,
                asked,
            });
            self.flight = Some(Flight {
                id,
                asked,
                handed: false,
            });
        }
        self.record_first(purpose)
    }

    /// Saves the thread, and goes on with `purpose` once that is done.
    fn record_first(&mut self, purpose: Purpose) -> Result<(), Refusal> {
        let Some(archive) = &self.archive else {
            return Err(self.fail_folder("Globe storage is unavailable. Nothing was sent.".into()));
        };
        let reply = archive.save(&self.record, std::mem::take(&mut self.unsaved));
        self.last_save = Instant::now();
        self.dirty = false;
        self.preparing = Some(Preparation::Recording(Some(purpose)));
        self.effects.push(Effect::Record(reply));
        self.changed();
        Ok(())
    }

    /// The result of an [`Effect::Record`].
    pub fn recorded(&mut self, catalog: &Catalog, result: Result<(), String>) {
        let purpose = match self.preparing.take() {
            Some(Preparation::Recording(purpose)) => purpose,
            Some(Preparation::Saving(purpose)) => return self.moved(purpose, result),
            _ => return,
        };
        self.saved(result.clone());
        if let Err(error) = result {
            if let Some(flight) = self.flight.take() {
                self.record.deliveries.retain(|d| d.id != flight.id);
                self.delivered = Some((flight.id, Err(Refusal::Unsaved)));
            }
            self.unread_if_sent(&purpose);
            self.fail_folder(format!("Nothing was sent. {error}"));
            return;
        }
        // A new thread now exists for good, whatever becomes of its prompt.
        if let Some(flight) = &self.flight
            && flight.asked == Delivered::Thread
        {
            self.delivered = Some((flight.id.clone(), Ok(Delivered::Thread)));
        }
        if let Some(purpose) = purpose
            && let Ok(Some((cwd, Purpose::Prompt(submission)))) = self.in_workspace(purpose)
        {
            // A failure shows in `error`.
            let _ = self.submit_in(catalog, cwd, *submission);
        }
        self.changed();
    }

    /// What became of a remote client's prompt, once that is known. Its owner
    /// asks after every operation.
    pub(crate) fn settle_delivery(&mut self) -> Option<(String, Result<Delivered, Refusal>)> {
        if let Some(done) = self.delivered.take() {
            return Some(done);
        }
        let flight = self.flight.as_ref()?;
        if self.preparing.is_some() || (flight.handed && self.agent.is_some()) {
            return None;
        }
        let flight = self.flight.take()?;
        // The writer had it and never said so. It stays on record, so that
        // the same id can't send it a second time.
        if flight.handed {
            return Some((flight.id, Err(Refusal::Unknown)));
        }
        let why = self.error.clone().unwrap_or_else(|| "Not sent.".into());
        self.forget(&flight);
        Some((flight.id, Err(Refusal::Failed(why))))
    }

    /// Drops the record of a prompt that certainly did not go. A new thread
    /// exists all the same, so its own stays.
    fn forget(&mut self, flight: &Flight) {
        if flight.asked != Delivered::Thread {
            self.record.deliveries.retain(|d| d.id != flight.id);
            self.save();
        }
    }

    /// Ends the agent's process. What it already said can still be received.
    pub(crate) fn halt(&mut self) -> Option<Runtime> {
        let agent = self.agent.as_mut()?;
        agent.allowed.clear();
        agent.runtime.take()
    }

    /// Starts keeping recent events. Without a watcher nothing is kept.
    pub(crate) fn start_log(&mut self) {
        if self.log.is_none() {
            self.log = Some(log::Log::new(&self.record.session));
        }
    }

    /// See [`log::Log::since`].
    pub(crate) fn changes_since(&self, seq: u64) -> Option<Vec<Change>> {
        self.log.as_ref()?.since(seq, &self.record)
    }

    pub(crate) fn trim_log(&mut self) {
        if let Some(log) = &mut self.log {
            log.trim();
        }
    }

    /// Takes what the agent said. Returns the block when all that happened is
    /// that its text grew, so that only its row needs drawing.
    pub fn receive(
        &mut self,
        catalog: &Catalog,
        updates: impl IntoIterator<Item = Update>,
    ) -> Option<BlockId> {
        let before = (self.state(), self.at_work());
        let active = self.replying();
        let model = self.active_choice().clone();
        let mut checkpoint = false;
        let mut completed = false;
        let mut other = false;
        let mut streamed = None;
        for update in updates {
            let event = match update {
                // Kept with the reply, which shows it, so that a restart or a tool that
                // opens can't lose it.
                Update::Error(reason) if self.record.session.turn_open() => {
                    Event::CutOff { reason }
                }
                Update::Error(error) => {
                    // The process ending must not hide why nothing will work.
                    self.error = Some(match self.lost {
                        true => format!("{} {error}", self.lost_message(&model)),
                        false => error,
                    });
                    other = true;
                    continue;
                }
                Update::Event(event) => event,
                Update::Reached(place) => {
                    self.reached(place);
                    continue;
                }
                // Neither is about this thread, so nothing in it needs drawing.
                Update::Spent(spent) => {
                    self.count(spent, &model);
                    continue;
                }
                Update::Limits(limits) => {
                    self.effects.push(Effect::Limits(model.provider, limits));
                    continue;
                }
            };
            match &event {
                Event::BlockDelta { block, .. } if streamed.is_none_or(|b| b == *block) => {
                    streamed = Some(*block)
                }
                _ => other = true,
            }
            if let Event::Sent(Command::Answer { request, decision }) = &event
                && !matches!(decision, Decision::Deny { .. })
                && let Some(request) = self.record.session.request(request)
                && request.ask.plan().is_some()
            {
                self.begin_after_plan(matches!(decision, Decision::AllowForSession { .. }));
            }
            match &event {
                Event::Sent(Command::Prompt(text)) => {
                    let prompt = self.prompt(text);
                    if !self.acknowledge_queued(&prompt) {
                        self.effects.push(Effect::Sent(prompt));
                    }
                    self.pending = None;
                    checkpoint = true;
                }
                Event::Sent(Command::Answer {
                    decision: Decision::Deny { message },
                    ..
                }) => self.effects.push(Effect::Declined(message.clone())),
                Event::Sent(Command::Answer {
                    decision: Decision::AllowForSession { grants, .. },
                    ..
                }) => self.remember_grants(grants),
                Event::ResumeFailed => {
                    self.lost = true;
                    self.error = Some(self.lost_message(&model));
                }
                Event::TurnStarted { .. } => {
                    self.lost = false;
                    checkpoint = true;
                }
                Event::RequestOpened { .. } => checkpoint = true,
                Event::TurnFinished { outcome } => {
                    completed = *outcome == Outcome::Completed && !self.stopping;
                    if completed {
                        self.limited_until.take_if(|(limited, _)| *limited == model);
                    }
                    if !completed {
                        self.pause_queue();
                    }
                    self.stopping = false;
                    checkpoint = true;
                }
                Event::Stopped => {
                    self.stopping = false;
                    checkpoint = true;
                }
                Event::ProcessExited { .. } => {
                    // A follow-up still waiting on its worktree check starts a new process.
                    let unsent = self.record.queue.sending && self.pending.is_none();
                    // An agent that had nothing to do can end at any time, which says
                    // nothing about a time to go on.
                    let idle = !self.replying();
                    if !completed && !unsent && idle {
                        self.halt_queue();
                    } else if !completed && !unsent {
                        self.pause_queue();
                    }
                    self.agent = None;
                    self.stopping = false;
                    self.pending = None;
                    checkpoint = true;
                }
                _ => {}
            }
            self.record_event(event, &model);
            if let Some(Command::Answer { request, .. }) = &self.pending
                && self.record.session.request(request).is_none()
            {
                self.pending = None;
            }
        }
        self.retire_agent();
        self.retire_setup(catalog.own());
        if !self.left_running() {
            self.error.take_if(|error| error == prompts::LEFT_RUNNING);
        }
        let ended = active && !self.replying();
        let goes_on = completed && !self.record.queue.is_empty() && !self.record.queue.paused;
        self.record.unread |= ended && !goes_on;
        // The owner calls [`Thread::save_if_dirty`] when it is due and the agent pauses.
        if self.dirty && (checkpoint || self.last_save.elapsed() >= SAVE_EVERY) {
            self.save()
        }
        // The agent may have begun a turn of its own by now, and the end of that one
        // sends the next prompt.
        if completed && !self.busy() {
            // A queue that can't go on pauses, which is all there is to say.
            let _ = self.advance(catalog);
        }
        if active && !self.replying() {
            if self.preparing.is_none() {
                // The agent may have changed the branch.
                self.look();
            }
            self.keep_after();
            if !self.record.unread {
                self.record.unread = true;
                self.dirty = true;
            }
        }
        if before != (self.state(), self.at_work()) || checkpoint {
            self.changed();
            other = true;
        }
        streamed.filter(|_| !other)
    }

    /// Adds what a turn used to what every turn has.
    fn count(&self, spent: Spent, model: &Model) {
        if let Some(archive) = &self.archive {
            archive.spent(Entry {
                at_ms: millis(SystemTime::now()),
                project: self.record.project.clone(),
                thread: self.record.id.clone(),
                provider: model.provider,
                model: spent.model,
                tokens: spent.tokens,
            });
        }
    }

    /// Says why the reply, or the question in it, ends now. The user did not
    /// stop it and may not remember it, so it counts as unread.
    fn close_early(&mut self) {
        let session = &self.record.session;
        let asked = match session.status() {
            Status::WaitingOnUser => true,
            Status::Working => false,
            _ => return,
        };
        let known = session.turns().last().is_some_and(|t| t.reason.is_some());
        if session.turn_open() && !known {
            let reason = match asked {
                true => "Closed before you answered.",
                false => "The reply was cut off, because Globe closed.",
            };
            let model = self.active_choice().clone();
            self.record_event(
                Event::CutOff {
                    reason: reason.into(),
                },
                &model,
            );
        }
        self.record.unread = true;
        self.dirty = true;
    }

    /// Stops the agent and keeps everything it said. Nothing is left to carry out.
    pub fn shutdown(&mut self) {
        if let Some(mut preparing) = self.preparing.take()
            && let Some(submission) = preparing.cancel()
        {
            self.refuse(submission, Refusal::Failed("Not sent.".into()));
        }
        self.pending = None;
        self.stopping = false;
        if let Some(agent) = self.agent.take() {
            // Join the writer before draining the events the owner hasn't taken yet.
            drop(agent.runtime);
            while let Ok(update) = agent.updates.try_recv() {
                if let Update::Spent(spent) = update {
                    self.count(spent, &agent.model);
                } else if let Update::Reached(place) = update {
                    self.reached(place);
                } else if let Update::Event(event) = update {
                    if let Event::Sent(Command::Prompt(text)) = &event {
                        let prompt = self.prompt(text);
                        self.acknowledge_queued(&prompt);
                    }
                    self.record_event(event, &agent.model);
                }
            }
            self.close_early();
            // A process stopped this way says no last word. Loading the file
            // would add the end for it, so add it now, or a watcher keeps a
            // reply that still streams.
            if self.at_work() {
                self.record_event(Event::ProcessExited { code: None }, &agent.model);
            }
        }
        // The writer has ended, so a prompt it didn't report never went.
        self.halt_queue();
        if self.dirty
            && let Some(archive) = &self.archive
        {
            let _ = archive.save(&self.record, std::mem::take(&mut self.unsaved));
            self.dirty = false;
        }
        self.effects.clear();
    }
}

/// What only tests may reach.
impl Thread {
    #[cfg(feature = "test-support")]
    pub fn record_mut(&mut self) -> &mut Record {
        &mut self.record
    }

    /// Runs this program in place of the installed CLI.
    #[cfg(feature = "test-support")]
    pub fn use_program(&mut self, program: PathBuf) {
        self.executable = Some(program);
    }

    /// Blocks until the archive has finished every job queued before this one.
    #[cfg(feature = "test-support")]
    pub fn drain_saves(&self) {
        if let Some(archive) = &self.archive {
            let _ = archive.load("/nowhere".into(), None).recv_blocking();
        }
    }
}
