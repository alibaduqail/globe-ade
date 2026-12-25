pub use crate::store::{History, Listing};
use crate::{accounts::Provider, models::Model, thread::Queue};
use globe_core::{
    git::Worktree,
    runtime::Permissions,
    session::{Outcome, Session, SessionId, TurnState},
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
const SETTLE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |age| age.as_millis() as u64)
}

/// Names a thread after the first words of its prompt.
fn summary(prompt: &str) -> String {
    prompt
        .split_whitespace()
        .take(12)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(64)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub model: Model,
    pub session: Option<SessionId>,
    pub resolved: String,
}

/// A change that a remote client asked for, kept so that asking again does not
/// send it again. It is written before the prompt goes to the agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    /// The turn the prompt started. Without one, nobody knows whether it went.
    #[serde(default)]
    pub turn: Option<usize>,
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
}

impl Outline {
    pub fn of(session: &Session) -> Self {
        let turns = session.turns();
        Self {
            turns: turns.len(),
            last: turns.last().map(|turn| turn.state.clone()),
        }
    }

    /// As it is once nothing runs any more.
    pub fn settled(mut self) -> Self {
        if let Some(last) = &mut self.last
            && !matches!(last, TurnState::Finished(_))
        {
            *last = TurnState::Finished(Outcome::Abandoned);
        }
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    pub id: String,
    pub project: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<Worktree>,
    pub title: String,
    pub archived: bool,
    #[serde(default)]
    pub pinned: bool,
    /// Done for now. The next prompt reopens the thread.
    #[serde(default)]
    pub settled: bool,
    /// When the thread last sent a prompt, finished a turn or was reopened.
    /// Zero means unknown, and loading replaces it with the file's time.
    #[serde(default)]
    pub updated_ms: u64,
    /// The text in the composer, not sent yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    /// The prompts that wait for a reply to end. A build that was never released
    /// called them `queued`.
    #[serde(default, alias = "queued", skip_serializing_if = "Queue::is_empty")]
    pub(crate) queue: Queue,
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
    pub sources: BTreeMap<usize, Source>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deliveries: Vec<Delivery>,
    /// When the file of an earlier build was written that this is a copy of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) copied_ms: Option<u64>,
    /// It was read from a file, so an engine that reads the project finds it.
    #[serde(skip)]
    pub(crate) saved: bool,
}

impl Record {
    pub fn new(project: PathBuf) -> Self {
        Self {
            origin: None,
            id: Uuid::new_v4().to_string(),
            project,
            worktree: None,
            title: UNTITLED.into(),
            archived: false,
            pinned: false,
            settled: false,
            updated_ms: 0,
            draft: String::new(),
            queue: Queue::default(),
            session: Session::new(),
            outline: None,
            model: None,
            effort: None,
            permissions: Permissions::default(),
            sources: BTreeMap::new(),
            deliveries: Vec::new(),
            copied_ms: None,
            saved: false,
        }
    }

    pub fn resume(&self, model: &Model) -> Option<SessionId> {
        self.sources
            .values()
            .next_back()
            .filter(|source| source.model.same_provider(model))
            .and_then(|source| source.session.clone())
    }

    pub fn worktree(&self) -> Option<&Worktree> {
        self.worktree.as_ref()
    }

    /// For a record that no chat shows yet. An open chat goes through `Chat::move_to`,
    /// which also closes what still runs in the old folder.
    pub fn in_worktree(mut self, tree: Worktree) -> Self {
        self.worktree = Some(tree);
        self
    }

    /// The change id of the remote message that started this turn.
    pub fn prompt_id(&self, turn: usize) -> Option<&str> {
        let found = self.deliveries.iter().find(|d| d.turn == Some(turn))?;
        Some(&found.id)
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

    pub fn unsent(&self) -> bool {
        match &self.outline {
            Some(outline) => outline.turns == 0,
            None => self.session.turns().is_empty(),
        }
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

    pub fn untitled(&self) -> bool {
        self.title == UNTITLED
    }

    pub fn drafted(&self) -> bool {
        self.unsent() && !self.draft.trim().is_empty()
    }

    /// A new thread the user has not written in, named or pinned. Choosing a
    /// model does not count.
    pub fn bare(&self) -> bool {
        self.unsent()
            && !self.drafted()
            && self.untitled()
            && self.origin.is_none()
            && !self.pinned
            && !self.archived
            && self.permissions == Permissions::Manual
    }

    /// A bare thread that also has no folder of its own, so nothing is lost
    /// with it.
    pub fn vacant(&self) -> bool {
        self.bare() && self.worktree.is_none()
    }

    /// The title. A draft without one goes by its first words.
    pub fn heading(&self) -> Cow<'_, str> {
        if self.untitled() && self.drafted() {
            summary(&self.draft).into()
        } else {
            self.title.as_str().into()
        }
    }

    pub fn name_after(&mut self, prompt: &str) {
        self.title = summary(prompt);
    }

    /// Records activity, which also reopens a settled thread.
    pub fn touch(&mut self) {
        self.settled = false;
        self.updated_ms = millis(SystemTime::now());
    }

    pub fn idle(&self, now_ms: u64) -> bool {
        !self.unsent()
            && !self.pinned
            && !self.archived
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
            id,
            project,
            worktree,
            title,
            archived,
            pinned,
            settled,
            updated_ms,
            draft,
            queue,
            session: _,
            outline: _,
            model,
            effort,
            permissions,
            sources,
            deliveries,
            copied_ms,
            saved: _,
        } = self;
        *origin == other.origin
            && *id == other.id
            && *project == other.project
            && *worktree == other.worktree
            && *title == other.title
            && *archived == other.archived
            && *pinned == other.pinned
            && *settled == other.settled
            && *updated_ms == other.updated_ms
            && *draft == other.draft
            && queue.same_prompts(&other.queue)
            && *model == other.model
            && *effort == other.effort
            && *permissions == other.permissions
            && *sources == other.sources
            && *deliveries == other.deliveries
            && *copied_ms == other.copied_ms
    }

    pub(crate) fn valid_id(&self) -> bool {
        Uuid::try_parse(&self.id).is_ok_and(|id| id.to_string() == self.id)
    }
}
