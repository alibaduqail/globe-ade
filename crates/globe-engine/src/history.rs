pub mod checkpoint;

pub use crate::store::{History, Listing};
use crate::{
    accounts::Provider,
    models::Model,
    thread::{Message, Queue, opening},
};
use globe_core::{
    git::{Kept, Pin, Worktree, github::PullRequest},
    runtime::{InteractionMode, Permissions, Resume},
    session::{Outcome, Picture, Session, SessionId, TurnState},
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const UNTITLED: &str = "New thread";
/// Names a thread whose first prompt only shows something.
const WORDLESS: &str = "About a picture";
const SETTLE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |age| age.as_millis() as u64)
}

/// The longest name a prompt gives a thread, in characters.
const LONGEST_NAME: usize = 64;

/// How people start a request. The words after them tell two threads apart.
const OPENERS: [&[&str]; 19] = [
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["will", "you"],
    &["i", "want", "you", "to"],
    &["i", "need", "you", "to"],
    &["i'd", "like", "you", "to"],
    &["i", "would", "like", "you", "to"],
    &["please"],
    &["pls"],
    &["ok"],
    &["okay"],
    &["so"],
    &["hey"],
    &["hi"],
    &["hello"],
    &["claude"],
    &["codex"],
    &["now"],
];

/// `words` without what people start a request with, unless that is all there is.
fn past_openers<'a>(words: &'a [&'a str]) -> &'a [&'a str] {
    let plain = |word: &str| {
        let word = word.trim_end_matches([',', '.', '!', ':']);
        word.to_lowercase().replace('’', "'")
    };
    let mut rest = words;
    while let Some(opener) = OPENERS.iter().find(|opener| {
        rest.len() > opener.len() && opener.iter().zip(rest).all(|(a, b)| *a == plain(b))
    }) {
        rest = &rest[opener.len()..];
    }
    rest
}

/// Words that lead on to the next one, so no name can end with them.
#[rustfmt::skip]
const LEADING_ON: [&str; 22] = [
    "a", "an", "and", "as", "at", "but", "by", "for", "from", "if", "in", "into", "is", "of",
    "on", "or", "so", "that", "the", "to", "with", "without",
];

/// Ends a name that is cut from a longer text: at the end of a part of the
/// sentence, if most of the words are before it, or else at a word that can end it.
fn end_well(name: &mut String) {
    let ends = |c: char| matches!(c, ',' | ';' | ':' | '.' | '!' | '?');
    // A file such as `hours.ts` has one of them inside its name.
    let mut parts = name.match_indices(' ').map(|(at, _)| at).rev();
    let part = parts.find(|&at| name[..at].ends_with(ends) && at * 2 >= name.len());
    if let Some(at) = part {
        name.truncate(at);
    }
    while let Some((before, last)) = name.rsplit_once(' ')
        && LEADING_ON.contains(&last.to_lowercase().as_str())
    {
        name.truncate(before.len());
    }
    let whole = name.trim_end_matches(ends).len();
    name.truncate(whole);
}

/// Names a thread after the first words of its prompt that say something.
fn summary(prompt: &str) -> String {
    let words: Vec<_> = prompt.split_whitespace().take(32).collect();
    let rest = past_openers(&words);
    let (mut name, mut taken) = (String::new(), 0);
    for word in rest.iter().take(12) {
        let length = name.chars().count() + 1 + word.chars().count();
        if !name.is_empty() && length > LONGEST_NAME {
            break;
        }
        if !name.is_empty() {
            name.push(' ');
        }
        name.extend(word.chars().take(LONGEST_NAME));
        taken += 1;
    }
    if taken < rest.len() {
        end_well(&mut name);
    }
    let capital = |word: &&str| word.starts_with(char::is_uppercase);
    match name.chars().next() {
        // The capital goes with the sentence.
        Some(first) if words.first().is_some_and(capital) => {
            let start = first.len_utf8();
            first.to_uppercase().chain(name[start..].chars()).collect()
        }
        _ => name,
    }
}

pub(crate) fn named_after(prompt: &str) -> String {
    let opening = opening(prompt);
    // A comment on a change begins with its place and the line.
    let place = |line: &str| {
        let line = line.split_once(" (").map_or(line, |(place, _)| place);
        let number = line.rsplit_once(':').map(|(_, number)| number);
        !line.contains(' ') && number.is_some_and(|n| n.parse::<u32>().is_ok())
    };
    let said = opening
        .lines()
        .filter(|line| !line.starts_with('>') && !place(line));
    let said = said.collect::<Vec<_>>().join("\n");
    let said = if said.trim().is_empty() {
        opening
    } else {
        &said
    };
    match summary(said) {
        name if name.is_empty() => WORDLESS.into(),
        name => name,
    }
}

pub(crate) fn message_title(text: &str, pictures: &[Picture]) -> String {
    if text.trim().is_empty() && pictures.iter().any(|p| p.document.is_some()) {
        "Attached file".into()
    } else {
        named_after(text)
    }
}

/// What answered a turn, and what it takes to go back to it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// Display label of a T3 turn that has no matching local provider. It must
    /// never supply a session or model for a subsequent local submission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_author: Option<String>,
    pub model: Model,
    pub session: Option<SessionId>,
    pub resolved: String,
    /// When it began, in milliseconds since 1970. Older builds didn't note it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    /// The place in the provider's session that it ended at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reached: Option<String>,
    /// How the thread's copy was before the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<Kept>,
    /// Why a snapshot could not be saved, if Globe tried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_kept: Option<String>,
    /// How the copy was once the reply had ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Kept>,
}

impl Source {
    pub fn checkpoints(&self) -> Option<(&Kept, &Kept)> {
        let pair = (self.kept.as_ref()?, self.after.as_ref()?);
        pair.0.same_scope(pair.1).then_some(pair)
    }
}

/// The session of another thread that a new one goes on from. The first turn of its
/// own gives the new one a session of its own. Until then, this isn't in
/// [`Source::session`]: an earlier build would go on in it, and change the other thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fork {
    /// How many turns are from the other thread.
    pub turns: usize,
    /// How many of these the session has. The last ones can have been stopped.
    pub known: usize,
    pub session: SessionId,
    /// See [`Source::reached`].
    pub from: String,
}

fn is_manual(permissions: &Permissions) -> bool {
    *permissions == Permissions::Manual
}

fn default_history_off() -> bool {
    true
}

/// The thread that a new one was begun from, and where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parent {
    pub thread: String,
    /// The first turn that isn't from there, which was that thread's prompt.
    pub turn: usize,
    /// The first thread that all of these come from.
    pub first: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation: Option<Delegation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_chat: Option<crate::side_chat::SideChat>,
    /// A normal fork keeps the source of a side question without sharing its lifecycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_context: Option<crate::side_chat::SideContext>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delegation {
    pub run_id: String,
    /// A shared checkout belongs to the originating thread even after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_root: Option<PathBuf>,
}

/// A change that a remote client asked for, kept so that asking again does not
/// send it again. It is written before the prompt goes to the agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    /// The turn the prompt started. Without one, nobody knows whether it went.
    #[serde(default)]
    pub turn: Option<usize>,
    /// A steer belongs to the existing turn, after its original prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followup: Option<usize>,
    /// Only an explicit queue removal proves the prompt never ran.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    pub asked: Delivered,
}

/// What the client was told it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Delivered {
    Prompt,
    /// A prompt that waited in the queue first.
    Queued,
    /// A new thread with its first prompt.
    Thread,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct GroupReceipt {
    pub group: Option<globe_core::thread_group::ThreadGroup>,
    pub sequence: u64,
}

impl GroupReceipt {
    pub(crate) fn reply(&self, thread: &str, command: &str) -> serde_json::Value {
        serde_json::json!({
            "threadId": thread,
            "group": self.group,
            "commandId": command,
            "sequence": self.sequence
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ContextTransfer {
    pub source: String,
    pub source_run: String,
    pub turn: usize,
    pub sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<Box<TransferCheckout>>,
    pub state: TransferState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TransferCheckout {
    pub thread: String,
    pub run: String,
    pub tree: Worktree,
    pub checkpoint: Kept,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum TransferState {
    RepositoryFork(Box<RepositoryFork>),
    Fork {
        native: bool,
    },
    Pending {
        text: String,
        next: usize,
        model: Model,
    },
    Consumed,
    Superseded,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RepositoryFork {
    pub destination: globe_core::runtime::repositories::Approval,
    pub branch: Option<String>,
    pub head: Option<String>,
}

impl ContextTransfer {
    pub(crate) fn reply(&self, target: &str) -> serde_json::Value {
        let mut reply = serde_json::json!({"sequence":self.sequence,"targetThreadId":target});
        if let TransferState::RepositoryFork(fork) = &self.state {
            reply["targetRepositoryPath"] = serde_json::json!(fork.destination.path());
        }
        reply
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ScheduleReceipt {
    pub fingerprint: [u8; 32],
    // The host saves the claim before changing the schedule. A crash between
    // the two saves leaves an unknown result, never permission to run again.
    pub result: Option<Result<serde_json::Value, String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LaunchOutput {
    pub(crate) schema: serde_json::Value,
    pub(crate) submitted: Option<SubmittedOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) outside_grant: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SubmittedOutput {
    pub by_turn: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_revision: Option<u64>,
    // JSON text keeps a submitted null distinct from a missing result and
    // avoids adding the result's nesting depth to each saved record.
    pub json: String,
    #[serde(skip)]
    pub saving: bool,
}

impl LaunchOutput {
    pub fn json(&self) -> Option<&str> {
        let output = self.submitted.as_ref()?;
        (!output.saving).then_some(&output.json)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    #[serde(default)]
    pub t3: bool,
    #[serde(default)]
    pub native_ids: Vec<(Provider, String)>,
    pub updated_ms: i64,
    pub turns: usize,
    pub branch: Option<String>,
    pub linked_root: Option<PathBuf>,
}

/// What a list needs of a transcript that is only on disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Outline {
    turns: usize,
    last: Option<TurnState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_revision: Option<u64>,
    /// Why the last turn was cut off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl Outline {
    pub fn of(session: &Session) -> Self {
        let turns = session.turns();
        Self {
            turns: turns.len(),
            last: turns.last().map(|turn| turn.state.clone()),
            last_revision: turns
                .len()
                .checked_sub(1)
                .and_then(|turn| session.turn_revision(turn)),
            reason: turns.last().and_then(|turn| turn.reason.clone()),
        }
    }

    /// Globe went away in the middle of the last turn.
    pub fn cut_off(&self) -> bool {
        self.last.as_ref().is_some_and(|last| {
            !matches!(last, TurnState::Finished(_)) && last.without_process() == Outcome::Abandoned
        })
    }

    /// As it is once nothing runs any more.
    pub fn settled(mut self) -> Self {
        if let Some(last) = &mut self.last {
            *last = TurnState::Finished(last.without_process());
        }
        self
    }
}

/// Where the user wants a new Git thread to run. Older drafts always made a worktree.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum WorkspaceChoice {
    Project,
    #[default]
    NewWorktree,
}

impl WorkspaceChoice {
    fn is_builtin(&self) -> bool {
        *self == Self::default()
    }
}

/// Archiving preserves settlement and pinning. The older `archived` field
/// still means settled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Visibility {
    #[default]
    Visible,
    /// Milliseconds since 1970, or no deadline.
    Snoozed {
        until_ms: Option<u64>,
    },
    Archived,
}

impl Visibility {
    pub fn snoozed(self) -> bool {
        matches!(self, Self::Snoozed { .. })
    }

    pub(crate) fn wake_time(self) -> Option<u64> {
        match self {
            Self::Snoozed { until_ms } => until_ms,
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) board_agent: Option<crate::board::Agent>,
    // Early Connect profiles used display names for seats. They cannot
    // authorize an agent. Retain the original values and keep the record local.
    #[serde(default, rename = "seat", skip_serializing_if = "Option::is_none")]
    legacy_seat: Option<String>,
    #[serde(default, rename = "memory", skip_serializing_if = "Option::is_none")]
    legacy_memory: Option<String>,
    pub id: String,
    pub project: PathBuf,
    #[serde(default)]
    pub(crate) workspace_choice: WorkspaceChoice,
    /// A Local placeholder is as empty as one starting in a new worktree.
    /// Older records had only the built-in starting choice.
    #[serde(default, skip_serializing_if = "WorkspaceChoice::is_builtin")]
    pub(crate) starting_workspace: WorkspaceChoice,
    /// An explicit worktree request must survive a failed checkout and a retry.
    /// HEAD means the current commit. Other names are local branches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) worktree_base: Option<String>,
    /// The desktop can change a draft's workspace before its owner's first send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) supervised_draft_base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<Worktree>,
    /// Until the agent accepts the first comparison prompt, a retry needs this same copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) comparison: Option<Pin>,
    /// Until a fresh provider starts, stay on the exact checkout the handoff verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) handoff_root: Option<PathBuf>,
    pub title: String,
    /// Only earlier versions set this. See [`Record::settle_archived`]. They
    /// can't read a thread without it, so it is still written.
    #[serde(default)]
    pub(crate) archived: bool,
    #[serde(default)]
    pub visibility: Visibility,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<globe_core::thread_group::ThreadGroup>,
    /// Done for now. The next prompt reopens the thread.
    #[serde(default)]
    pub settled: bool,
    /// Something ended that the user has not seen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) unread: bool,
    /// When the thread last sent a prompt, finished a turn or was reopened.
    /// Zero means unknown, and loading replaces it with the file's time.
    #[serde(default)]
    pub updated_ms: u64,
    /// How many files of the thread's copy the project lacked when somebody last
    /// looked. None while nobody has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) outside: Option<usize>,
    /// What became of the thread's branch on GitHub, when somebody last asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pull: Option<PullRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) links: Vec<crate::links::Item>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) issue_writes: BTreeMap<String, crate::thread::issues::Receipt>,
    /// The thread's copy has work that the pull request doesn't.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) beyond: bool,
    /// The text in the composer, not sent yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    /// The pictures beside it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub draft_pictures: Vec<Picture>,
    /// The prompts that wait for a reply to end. A build that was never released
    /// called them `queued`.
    #[serde(default, alias = "queued", skip_serializing_if = "Queue::is_empty")]
    pub(crate) queue: Queue,
    /// When the queue goes on by itself, in milliseconds since 1970, because the
    /// user said so. A time that passed while Globe was closed counts no more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) goes_on_ms: Option<u64>,
    /// The transcript, which is saved apart from the rest. It is empty until
    /// [`Record::opened`].
    #[serde(skip)]
    pub session: Session,
    /// Stands in for the transcript while that is only on disk.
    #[serde(default, skip_serializing)]
    pub(crate) outline: Option<Outline>,
    #[serde(default)]
    pub model: Option<Model>,
    /// The effort level chosen for this thread. Without one, the model's own level applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Chosen in the composer. It applies to the prompts sent after the choice.
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub interaction: InteractionMode,
    /// Only explicit consent lets a new provider session receive earlier messages.
    /// Keep both values on disk and on the link. Older records omit this choice.
    #[serde(default = "default_history_off")]
    pub(crate) history_off: bool,
    /// What the space started the thread on. Anything else is the user's own choice.
    #[serde(default, skip_serializing_if = "is_manual")]
    pub started_on: Permissions,
    #[serde(default)]
    pub sources: BTreeMap<usize, Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fork: Option<Fork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) parent: Option<Parent>,
    /// The files that the thread began with, if they come from another thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) began_with: Option<Kept>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deliveries: Vec<Delivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) launch_output: Option<Box<LaunchOutput>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) schedule_receipts: BTreeMap<String, ScheduleReceipt>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) group_receipts: BTreeMap<String, GroupReceipt>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) transfers: BTreeMap<String, ContextTransfer>,
    /// When the file of an earlier build was written that this is a copy of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) copied_ms: Option<u64>,
    /// It was read from a file, so an engine that reads the project finds it.
    #[serde(skip)]
    pub(crate) saved: bool,
}

impl Record {
    /// The second pane can reach the host after the first send, even across
    /// a reconnect. Its unsent draft must already name the reviewed copy.
    pub fn comparison_draft(
        project: PathBuf,
        draft: String,
        model: Model,
        effort: Option<String>,
        pin: Pin,
    ) -> Self {
        Self {
            draft,
            model: Some(model),
            effort,
            comparison: Some(pin),
            permissions: Permissions::Manual,
            started_on: Permissions::Manual,
            ..Self::new(project)
        }
    }

    pub fn board_agent(&self) -> Option<crate::board::Agent> {
        self.board_agent
    }

    pub fn new(project: PathBuf) -> Self {
        Self::new_in_workspace(project, WorkspaceChoice::default())
    }

    /// A new sibling thread keeps its explicit base across checkout retries.
    pub fn new_worktree(project: PathBuf, base: String) -> Self {
        Self {
            worktree_base: Some(base),
            ..Self::new_in_workspace(project, WorkspaceChoice::NewWorktree)
        }
    }

    pub fn worktree_base(&self) -> Option<&str> {
        self.worktree_base.as_deref()
    }

    /// Apply the project's preference once, before the thread has an owner.
    pub fn new_in_workspace(project: PathBuf, workspace_choice: WorkspaceChoice) -> Self {
        Self {
            origin: None,
            board_agent: None,
            legacy_seat: None,
            legacy_memory: None,
            id: Uuid::new_v4().to_string(),
            project,
            workspace_choice,
            starting_workspace: workspace_choice,
            worktree_base: None,
            supervised_draft_base: None,
            worktree: None,
            comparison: None,
            handoff_root: None,
            title: UNTITLED.into(),
            archived: false,
            visibility: Visibility::Visible,
            pinned: false,
            group: None,
            settled: false,
            unread: false,
            updated_ms: 0,
            outside: None,
            pull: None,
            links: Vec::new(),
            issue_writes: BTreeMap::new(),
            beyond: false,
            draft: String::new(),
            draft_pictures: Vec::new(),
            queue: Queue::default(),
            goes_on_ms: None,
            session: Session::new(),
            outline: None,
            model: None,
            effort: None,
            permissions: Permissions::default(),
            interaction: InteractionMode::default(),
            history_off: default_history_off(),
            started_on: Permissions::default(),
            sources: BTreeMap::new(),
            fork: None,
            parent: None,
            began_with: None,
            deliveries: Vec::new(),
            launch_output: None,
            schedule_receipts: BTreeMap::new(),
            group_receipts: BTreeMap::new(),
            transfers: BTreeMap::new(),
            copied_ms: None,
            saved: false,
        }
    }

    pub fn resume(&self, model: &Model) -> Option<Resume> {
        let (&turn, source) = self.sources.last_key_value()?;
        if source.external_author.is_some() || !source.model.same_provider(model) {
            return None;
        }
        // Without a copy, both threads work in the same folder.
        let moved = self.worktree.is_some() && self.parent.as_ref().is_some_and(|p| p.turn > 0);
        if let Some(session) = &source.session {
            return Some(Resume {
                moved,
                ..session.clone().into()
            });
        }
        let fork = self.fork.as_ref().filter(|fork| turn < fork.turns)?;
        Some(Resume {
            session: fork.session.clone(),
            from: Some(fork.from.clone()),
            moved,
        })
    }

    /// Whether the agent will go on without knowing the last of what the thread shows.
    pub fn forgets(&self) -> bool {
        let last = self.sources.last_key_value();
        let own = |fork: &&Fork| last.is_some_and(|(turn, _)| *turn < fork.turns);
        let fork = self.fork.as_ref().filter(own);
        fork.is_some_and(|fork| fork.known < fork.turns)
    }

    pub fn local_only(&self) -> bool {
        self.legacy_seat.is_some()
            || self.board_agent().is_some()
            || self.repository_fork().is_some()
    }

    pub(crate) fn repository_fork(&self) -> Option<&RepositoryFork> {
        self.transfers.values().find_map(|t| match &t.state {
            TransferState::RepositoryFork(fork) => Some(fork.as_ref()),
            _ => None,
        })
    }

    pub fn worktree(&self) -> Option<&Worktree> {
        self.worktree.as_ref()
    }

    /// For a record that no chat shows yet. An open chat goes through `Chat::move_to`,
    /// which also closes what still runs in the old folder.
    pub fn in_worktree(mut self, tree: Worktree) -> Self {
        self.workspace_choice = WorkspaceChoice::NewWorktree;
        self.worktree_base = None;
        self.worktree = Some(tree);
        self
    }

    /// Notes the branch that this thread's folder is on. Returns whether it is
    /// another one.
    pub(crate) fn follow_branch(&mut self, name: &str) -> bool {
        match &mut self.worktree {
            Some(tree) if tree.branch != name => {
                tree.branch = name.to_owned();
                // That was about the other branch.
                self.pull = None;
                true
            }
            _ => false,
        }
    }

    /// The change id of the remote message that started this turn.
    pub fn prompt_id(&self, turn: usize) -> Option<&str> {
        let found = self
            .deliveries
            .iter()
            .find(|d| d.turn == Some(turn) && d.followup.is_none())?;
        Some(&found.id)
    }

    pub fn outside_output(&self, turn: usize, grant: Uuid) -> Option<&LaunchOutput> {
        self.output_for(turn)
            .filter(|o| o.outside_grant == Some(grant))
    }

    pub(crate) fn output_for(&self, turn: usize) -> Option<&LaunchOutput> {
        // Rewind detaches the launch delivery, even if a later prompt reuses its index.
        self.launch_output.as_deref().filter(|_| {
            self.deliveries
                .first()
                .is_some_and(|d| d.turn == Some(turn) && !d.cancelled)
        })
    }

    /// Whether the transcript has been read from disk. A new thread has nothing
    /// to read.
    pub fn opened(&self) -> bool {
        self.outline.is_none()
    }

    pub(crate) fn open_with(&mut self, session: Session) {
        self.session = session;
        self.outline = None;
    }

    /// Returns the stored count without opening a transcript for a list row.
    pub fn turn_count(&self) -> usize {
        self.outline
            .as_ref()
            .map_or_else(|| self.session.turns().len(), |outline| outline.turns)
    }

    /// With an unopened transcript only the latest run is available.
    pub fn run_id(&self, turn: usize) -> String {
        let revision = match &self.outline {
            Some(outline) if outline.turns.checked_sub(1) == Some(turn) => outline.last_revision,
            _ => self.session.turn_revision(turn),
        };
        crate::thread::questions::run_at(&self.id, turn, revision)
    }

    pub fn turn_for_run(&self, run: &str) -> Option<usize> {
        let turn = run.rsplit_once(':')?.1.split('.').next()?.parse().ok()?;
        self.session.turns().get(turn)?;
        (self.run_id(turn) == run).then_some(turn)
    }

    pub fn unsent(&self) -> bool {
        self.turn_count() == 0
    }

    /// The outline, also of a transcript that is here.
    pub(crate) fn outlined(&self) -> Outline {
        let outline = self.outline.clone();
        outline.unwrap_or_else(|| Outline::of(&self.session))
    }

    pub(crate) fn last_turn(&self) -> Option<&TurnState> {
        match &self.outline {
            Some(outline) => outline.last.as_ref(),
            None => self.session.turns().last().map(|turn| &turn.state),
        }
    }

    /// Why the last turn was cut off, if it was and somebody knew.
    pub(crate) fn cut_off_reason(&self) -> Option<&str> {
        match &self.outline {
            Some(outline) => outline.reason.as_deref(),
            None => self.session.turns().last()?.reason.as_deref(),
        }
    }

    /// The last turn did not get to its end, so there is something left to do.
    pub(crate) fn unfinished(&self) -> bool {
        matches!(
            self.last_turn(),
            Some(TurnState::Finished(
                Outcome::Abandoned | Outcome::Failed { .. }
            ))
        )
    }

    pub fn untitled(&self) -> bool {
        self.title == UNTITLED
    }

    pub fn drafted(&self) -> bool {
        // A slash or an at sign alone is the start of a choice in a menu, and no name.
        let says = self.draft.chars().any(char::is_alphanumeric);
        self.unsent() && self.has_draft() && (says || !self.draft_pictures.is_empty())
    }

    /// Something in the composer waits to be sent.
    pub(crate) fn has_draft(&self) -> bool {
        !(self.draft.trim().is_empty() && self.draft_pictures.is_empty())
    }

    /// All that is in the composer.
    pub fn draft_message(&self) -> Message {
        Message {
            text: self.draft.clone(),
            pictures: self.draft_pictures.clone(),
        }
    }

    pub(crate) fn set_draft(&mut self, Message { text, pictures }: Message) {
        self.draft = text;
        self.draft_pictures = pictures;
    }

    /// An untouched thread still using its starting workspace, interaction mode and
    /// permissions. Choosing a model does not count.
    pub fn bare(&self) -> bool {
        self.unsent()
            && !self.has_draft()
            && self.deliveries.is_empty()
            && self.queue.is_empty()
            && self.links.is_empty()
            && self.untitled()
            && self.origin.is_none()
            && self.comparison.is_none()
            && self.side_chat().is_none()
            && !self.pinned
            && self.group.is_none()
            && self.group_receipts.is_empty()
            && self.transfers.is_empty()
            && self.workspace_choice == self.starting_workspace
            && self.permissions == self.started_on
            && self.interaction == InteractionMode::Default
    }

    /// A bare thread that also has no folder of its own, so nothing is lost
    /// with it.
    pub fn vacant(&self) -> bool {
        self.bare() && self.worktree.is_none()
    }

    pub fn links(&self) -> &[crate::links::Item] {
        &self.links
    }

    /// The thread that this one was begun from.
    pub fn parent(&self) -> Option<&Parent> {
        self.parent.as_ref()
    }

    pub fn delegation(&self) -> Option<&Delegation> {
        self.parent()?.delegation.as_ref()
    }

    pub fn delegated_by(&self) -> Option<&str> {
        self.delegation()?;
        Some(&self.parent()?.thread)
    }

    /// The first of the threads that were begun from one another, so that tries at the
    /// same thing can be told from other threads.
    pub fn family(&self) -> &str {
        self.parent
            .as_ref()
            .map_or(&self.id, |parent| &parent.first)
    }

    /// Whether it has a conversation, and all of that happened in another thread.
    pub fn only_inherited(&self) -> bool {
        let turns = self.turn_count();
        let all = |parent: &Parent| (1..=parent.turn).contains(&turns);
        self.parent.as_ref().is_some_and(all)
    }

    /// The title. A draft without one goes by its first words.
    pub fn heading(&self) -> Cow<'_, str> {
        if self.untitled() && self.drafted() {
            message_title(&self.draft, &self.draft_pictures).into()
        } else {
            self.title.as_str().into()
        }
    }

    pub fn name_after(&mut self, prompt: &str) {
        self.title = message_title(prompt, self.session.attached());
    }

    /// Earlier versions could archive a thread as well as settle it. They kept its
    /// mark for an unread reply and didn't show it.
    pub(crate) fn settle_archived(&mut self) {
        if std::mem::take(&mut self.archived) {
            self.settled = true;
            self.unread = false;
        }
    }

    /// A wake is activity. Otherwise auto-settlement could immediately hide it again.
    pub(crate) fn wake(&mut self) -> bool {
        let Visibility::Snoozed { until_ms } = self.visibility else {
            return false;
        };
        self.visibility = Visibility::Visible;
        self.settled = false;
        // Loading an expired snooze changes nothing on disk. Use its deadline
        // so each restart doesn't make the same old thread look new again.
        let now = millis(SystemTime::now());
        self.updated_ms = self.updated_ms.max(until_ms.unwrap_or(now).min(now));
        true
    }

    /// Records activity, which also reopens a settled thread.
    pub fn touch(&mut self) {
        self.settled = false;
        self.updated_ms = millis(SystemTime::now());
    }

    pub fn idle(&self, now_ms: u64) -> bool {
        !self.unsent()
            && !self.pinned
            && u128::from(now_ms.saturating_sub(self.updated_ms)) >= SETTLE_AFTER.as_millis()
    }

    /// The record without its transcript.
    pub(crate) fn head(&self) -> Self {
        Self {
            session: Session::new(),
            ..self.clone()
        }
    }

    /// Whether everything but the transcript is the same. The queue's state is
    /// no part of a record, only its prompts are.
    pub(crate) fn same_head(&self, other: &Self) -> bool {
        // Every field is named, so that a new one can't be missed.
        let Self {
            origin,
            board_agent,
            legacy_seat,
            legacy_memory,
            id,
            project,
            workspace_choice,
            starting_workspace,
            worktree_base,
            supervised_draft_base,
            worktree,
            comparison,
            handoff_root,
            title,
            archived,
            visibility,
            pinned,
            group,
            settled,
            updated_ms,
            unread,
            outside,
            pull,
            links,
            issue_writes,
            beyond,
            draft,
            draft_pictures,
            queue,
            goes_on_ms,
            session: _,
            outline: _,
            model,
            effort,
            permissions,
            interaction,
            history_off,
            started_on,
            sources,
            fork,
            parent,
            began_with,
            deliveries,
            launch_output,
            schedule_receipts,
            group_receipts,
            transfers,
            copied_ms,
            saved: _,
        } = self;
        *origin == other.origin
            && *board_agent == other.board_agent
            && *legacy_seat == other.legacy_seat
            && *legacy_memory == other.legacy_memory
            && *id == other.id
            && *project == other.project
            && *workspace_choice == other.workspace_choice
            && *starting_workspace == other.starting_workspace
            && *worktree_base == other.worktree_base
            && *supervised_draft_base == other.supervised_draft_base
            && *worktree == other.worktree
            && *comparison == other.comparison
            && *handoff_root == other.handoff_root
            && *title == other.title
            && *archived == other.archived
            && *visibility == other.visibility
            && *pinned == other.pinned
            && *group == other.group
            && *settled == other.settled
            && *updated_ms == other.updated_ms
            && *unread == other.unread
            && *draft == other.draft
            && *draft_pictures == other.draft_pictures
            && queue.same_prompts(&other.queue)
            && *model == other.model
            && *effort == other.effort
            && *permissions == other.permissions
            && *interaction == other.interaction
            && *history_off == other.history_off
            && *started_on == other.started_on
            && *sources == other.sources
            && *fork == other.fork
            && *parent == other.parent
            && *began_with == other.began_with
            && *deliveries == other.deliveries
            && *launch_output == other.launch_output
            && *schedule_receipts == other.schedule_receipts
            && *group_receipts == other.group_receipts
            && *transfers == other.transfers
            && *copied_ms == other.copied_ms
            && *goes_on_ms == other.goes_on_ms
            && *outside == other.outside
            && *pull == other.pull
            && *links == other.links
            && *issue_writes == other.issue_writes
            && *beyond == other.beyond
    }

    pub(crate) fn valid_id(&self) -> bool {
        Uuid::try_parse(&self.id).is_ok_and(|id| id.to_string() == self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::{Record, WorkspaceChoice, summary};

    #[test]
    fn a_saved_connect_seat_does_not_become_an_ordinary_remote_chat() {
        let record = Record::new("/project".into());
        let mut bytes = serde_json::to_value(&record).unwrap();
        bytes["seat"] = "main".into();
        bytes["memory"] = "last version".into();
        let old: Record = serde_json::from_value(bytes).unwrap();
        assert!(old.local_only());
        assert!(!old.available_to_phone());
        assert!(old.board_agent().is_none());
        assert!(!old.same_head(&record));
        let roundtrip = serde_json::to_value(&old).unwrap();
        assert_eq!(roundtrip["seat"], "main");
        assert_eq!(roundtrip["memory"], "last version");
    }

    #[test]
    fn project_workspace_preserves_vacancy_and_explicit_choices_across_serialization() {
        let old = Record::new("/project".into());
        let mut encoded = serde_json::to_value(old).unwrap();
        assert!(encoded.get("starting_workspace").is_none());
        encoded["workspace_choice"] = "Project".into();
        let explicit: Record = serde_json::from_value(encoded).unwrap();
        assert!(!explicit.vacant(), "an existing local choice must be kept");

        let mut local = Record::new_in_workspace("/project".into(), WorkspaceChoice::Project);
        assert!(local.vacant());
        let roundtrip: Record =
            serde_json::from_slice(&serde_json::to_vec(&local).unwrap()).unwrap();
        assert!(roundtrip.vacant());
        assert_eq!(roundtrip.workspace_choice, WorkspaceChoice::Project);
        local.workspace_choice = WorkspaceChoice::NewWorktree;
        assert!(!local.vacant(), "an explicit worktree choice must be kept");
        let worktree = Record::new_worktree("/project".into(), "main".into());
        assert_eq!(worktree.workspace_choice, WorkspaceChoice::NewWorktree);
        assert_eq!(worktree.worktree_base(), Some("main"));
    }

    #[test]
    fn a_sign_that_opens_a_menu_is_no_name() {
        let mut record = Record::new("/project".into());
        let title = record.heading().into_owned();
        for (draft, named) in [("/", false), (" @", false), ("/c", true), ("é", true)] {
            record.draft = draft.into();
            assert_eq!(record.drafted(), named, "{draft}");
            assert_eq!(record.heading() != title, named, "{draft}");
            assert!(!record.bare(), "{draft} is text that somebody typed");
        }
    }

    #[test]
    fn a_comment_names_a_thread_after_what_it_says() {
        for (prompt, name) in [
            (
                "src/hours.ts:2\n> return day;\nSaturday is missing",
                "Saturday is missing",
            ),
            (
                "a.rs:7 (before the change)\nWhy did this go?",
                "Why did this go?",
            ),
            // Nothing else was said.
            ("src/hours.ts:2", "src/hours.ts:2"),
            ("Meet at 12:30", "Meet at 12:30"),
        ] {
            assert_eq!(super::named_after(prompt), name);
        }
    }

    #[test]
    fn a_name_starts_where_the_prompt_says_something_and_ends_with_a_word() {
        for (prompt, name) in [
            ("can you look at saturday again", "look at saturday again"),
            ("ok so, mum called and said the", "mum called and said the"),
            ("Please run the tests", "Run the tests"),
            ("Could you please explain é", "Explain é"),
            ("I’d like you to add élan", "Add élan"),
            ("Fix the footer", "Fix the footer"),
            // Nothing else to go by.
            ("can you", "can you"),
            ("please", "please"),
        ] {
            assert_eq!(summary(prompt), name);
        }
        let long =
            "Rename every configuration parameter throughout the documentation, then translate";
        let name = summary(long);
        assert_eq!(name, "Rename every configuration parameter throughout");
        for (prompt, name) in [
            (
                "Make a small website for my pottery course, with the dates and the prices of each evening",
                "Make a small website for my pottery course",
            ),
            (
                "Change the closing time in src/hours.ts and then make sure that the page and the server agree",
                "Change the closing time in src/hours.ts and then make sure",
            ),
            // Too little is left before the comma.
            (
                "Tomorrow, when the shop is closed, move all of the orders from the old table to the new",
                "Tomorrow, when the shop is closed",
            ),
        ] {
            assert_eq!(summary(prompt), name);
        }
        assert_eq!(summary(&"é".repeat(200)).chars().count(), 64);
    }
}
