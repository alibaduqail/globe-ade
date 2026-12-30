//! What happened to one agent session, in terms that fit any agent.
//!
//! [`Session::apply`] is the only way state changes, and it numbers every
//! event. Everything else is a read.

use crate::{claude, runtime::codex, usage::Context};
pub mod attachments;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// The number globe gives an event when it applies it. Strictly increasing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(u64);

macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub struct $name(String);

        impl $name {
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

string_id! {
    /// Names a session. The agent assigns it, and it outlives a process.
    SessionId
}
string_id! {
    /// Names one request to the user. The agent assigns it.
    RequestId
}
string_id! {
    /// Names one tool call. The agent assigns it.
    ToolCallId
}
string_id! {
    /// Names one thing that runs in the background. The agent assigns it.
    TaskId
}

/// Names one block of a reply. Opaque: the decoder assigns it, unique within
/// one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BlockId(u64);

impl BlockId {
    pub(crate) fn new(n: u64) -> Self {
        Self(n)
    }

    pub(crate) fn next_number(self) -> u64 {
        self.0.saturating_add(1)
    }
}

/// What the host sends to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    Prompt(String),
    /// Provider-native input for an already running turn. Sent only on receipt.
    Steer {
        turn: String,
        text: String,
    },
    Answer {
        request: RequestId,
        decision: Decision,
    },
    Interrupt,
}

/// Prompt attachments keep the original image wire format. Documents have
/// separate metadata and live below a private directory beside the images.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// The file's name in the thread's folder of pictures.
    pub file: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<attachments::Document>,
}

impl Picture {
    pub fn document(id: &str, name: String, size_bytes: usize) -> Option<Self> {
        let file = format!("{id}.{}", attachments::extension(&name));
        let picture = Self {
            file,
            width: 0,
            height: 0,
            document: Some(attachments::Document { name, size_bytes }),
        };
        picture.document_id()?;
        Some(picture)
    }

    pub fn document_id(&self) -> Option<&str> {
        let doc = self.document.as_ref()?;
        let (id, ext) = self.file.split_once('.')?;
        (self.width == 0
            && self.height == 0
            && attachments::valid_id(id)
            && attachments::AnswerAttachment::valid_name(&doc.name)
            && (1..=attachments::MAX_BYTES).contains(&doc.size_bytes)
            && ext == attachments::extension(&doc.name))
        .then_some(id)
    }

    /// Where its file is. A name that a saved thread gives must not lead out of
    /// the folder, or an agent would be sent some other file.
    pub fn path(&self, folder: &Path) -> Option<PathBuf> {
        if self.document.is_some() {
            self.document_id()?;
            return Some(folder.join("files").join(&self.file));
        }
        let mut parts = Path::new(&self.file).components();
        let plain = matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(name)), None) if name == self.file.as_str()
        );
        plain.then(|| folder.join(&self.file))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    /// Run the tool with this input.
    Allow {
        #[serde(deserialize_with = "deserialize_tool_input")]
        input: Value,
    },
    /// Run it, and stop asking about what `grants` covers until the agent's
    /// process ends.
    AllowForSession {
        #[serde(deserialize_with = "deserialize_tool_input")]
        input: Value,
        grants: Vec<Grant>,
    },
    Deny {
        message: String,
    },
}

/// Everything that can happen to a session. Threads are saved as these, so never
/// rename a variant or a field, and give a new field a default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    Sent(Command),
    GoalChanged(Option<crate::goals::Goal>),
    /// Only the names and the user's own words enter history. The provider
    /// receives the host paths separately as part of its ordinary answer.
    QuestionAnswered(AttachedAnswer),
    /// The prompt that comes next shows these. It has an event of its own, so
    /// that a build which doesn't know it still reads the prompt.
    Attached {
        pictures: Vec<Picture>,
    },
    TurnStarted {
        session: SessionId,
        model: String,
        cwd: String,
    },
    BlockStarted {
        block: BlockId,
        kind: BlockKind,
    },
    BlockDelta {
        block: BlockId,
        text: String,
    },
    BlockCompleted {
        block: BlockId,
        content: BlockContent,
        aborted: bool,
    },
    ToolFinished {
        call: ToolCallId,
        output: String,
        is_error: bool,
    },
    RequestOpened {
        request: RequestId,
        call: ToolCallId,
        ask: Ask,
    },
    RequestWithdrawn {
        request: RequestId,
    },
    TurnFinished {
        outcome: Outcome,
    },
    /// The provider would not open the session it was asked to resume. Asking
    /// again cannot work, so the host has to offer a new one.
    ResumeFailed,
    /// A new process took over the session, as when it is resumed.
    ProcessStarted,
    ProcessExited {
        code: Option<i32>,
    },
    /// Why the process is about to end before its turn does, in words for the
    /// user.
    CutOff {
        reason: String,
    },
    /// A subagent said or did something. `parent` is the call that started it.
    /// Its own calls end with [`Event::ToolFinished`], like any other.
    SubagentBlock {
        parent: ToolCallId,
        block: BlockId,
        content: BlockContent,
        aborted: bool,
    },
    /// Everything that the agent runs in the background now. It can outlive the
    /// turn that started it, and the agent may start a turn when it ends.
    Background {
        tasks: Vec<Task>,
    },
    /// The turn that is about to finish was the agent's own, so a prompt that it
    /// seemed to answer still waits. The two can cross on their way.
    TurnUnprompted,
    /// The model service did not answer as it should, and the agent is about to
    /// ask again.
    Retrying(Retry),
    /// Nothing the user stopped runs any more, and no turn was open to finish.
    Stopped,
    /// How much of its context the main agent fills. Without a `window`, the size
    /// is what it was for this model.
    ContextUsed {
        model: String,
        used: u64,
        #[serde(default)]
        window: Option<u64>,
    },
    Unrecognized {
        kind: String,
    },
}

pub(crate) enum RequestExpiry<'a> {
    One(&'a RequestId),
    All,
    None,
}

impl Event {
    pub(crate) fn request_expiry(&self) -> RequestExpiry<'_> {
        match self {
            Self::Sent(Command::Answer { request, .. })
            | Self::RequestWithdrawn { request }
            | Self::QuestionAnswered(AttachedAnswer { request, .. }) => RequestExpiry::One(request),
            // Not with a turn: a subagent's request outlives the turn that started it.
            Self::ProcessExited { .. } => RequestExpiry::All,
            _ => RequestExpiry::None,
        }
    }
}

/// Why a reply takes longer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retry {
    /// A sentence for the user.
    pub reason: String,
    /// Which try comes next, and how many there are, if the agent says so.
    #[serde(default)]
    pub attempt: Option<(u32, u32)>,
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskWait {
    #[default]
    Unavailable,
    Detached,
    Working,
    NeedsUser,
}

impl TaskWait {
    fn unavailable(&self) -> bool {
        *self == Self::Unavailable
    }
}

/// A command or a subagent that runs in the background.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    #[serde(default, skip_serializing_if = "TaskWait::unavailable")]
    pub wait: TaskWait,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workflow: bool,
    /// What it is for, in the agent's words.
    pub description: String,
    /// The call that started it, once the agent has said which.
    #[serde(default)]
    pub call: Option<ToolCallId>,
}

/// The part of a session that ends with the agent's process. It is not saved.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passing {
    requests: Vec<Request>,
    background: Vec<Task>,
    retry: Option<Retry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    Text,
    Thinking,
    ToolCall { call: ToolCallId, name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockContent {
    Text(String),
    Thinking(String),
    ToolCall {
        call: ToolCallId,
        name: String,
        #[serde(deserialize_with = "deserialize_tool_input")]
        input: Value,
    },
}

/// What a request asks of the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ask {
    Permission {
        tool: String,
        #[serde(deserialize_with = "deserialize_tool_input")]
        input: Value,
        description: Option<String>,
        /// What allowing for the session would cover. Empty when the agent
        /// offers no such thing.
        grants: Vec<Grant>,
        /// Boxed, because it is rarely there and every event would be longer.
        #[serde(default, skip_serializing_if = "Why::unsaid")]
        why: Box<Why>,
    },
    /// The agent's questions, and the tool input they came in, which an answer
    /// builds on.
    Question {
        questions: Vec<Question>,
        #[serde(deserialize_with = "deserialize_tool_input")]
        input: Value,
    },
}

impl Ask {
    /// The plan that the user is asked to agree to, if this is about one. It is
    /// empty when the agent wrote none, and to agree still lets it begin.
    pub fn plan(&self) -> Option<&str> {
        match self {
            Self::Permission { tool, input, .. } if tool == claude::PLAN => {
                Some(claude::plan(input).unwrap_or_default())
            }
            _ => None,
        }
    }
}

/// Why the agent has to ask, as far as it says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Why {
    pub reason: Option<String>,
    /// The path that stopped it, as when a command writes outside the folder.
    pub path: Option<String>,
}

impl Why {
    fn unsaid(&self) -> bool {
        *self == Self::default()
    }
}

/// Something an agent offers to stop asking about until its process ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Grant {
    /// Use a tool when its input matches the rule. Without a rule, any input.
    Tool { tool: String, rule: Option<String> },
    /// Treat the folder as one of the thread's own.
    Folder(String),
    /// Edit files in those folders, and run file commands there.
    Edits,
    /// Change or delete these files.
    Files(Vec<String>),
    /// Run this command again in this folder.
    Command { command: String, folder: String },
    /// Connect to this host.
    Host { host: String, protocol: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub text: String,
    pub header: Option<String>,
    pub options: Vec<Choice>,
    pub multi_select: bool,
    /// A single written answer can take the place of a listed option.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_custom_answer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedAnswer {
    pub request: RequestId,
    pub opened_at: u64,
    pub answers: Vec<String>,
    pub files: Vec<attachments::AnswerAttachment>,
}

impl AttachedAnswer {
    fn labels(&self) -> Vec<String> {
        let mut labels = self.answers.clone();
        for file in &self.files {
            if let Some(label) = labels.get_mut(file.question) {
                if !label.is_empty() {
                    label.push('\n');
                }
                label.push_str(&file.name);
            }
        }
        labels
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Completed,
    Failed {
        errors: Vec<String>,
    },
    Interrupted,
    /// The process ended before the turn did.
    Abandoned,
}

/// Facts about the session, refreshed at the start of every turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub model: String,
    pub cwd: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Process {
    #[default]
    Running,
    Exited {
        code: Option<i32>,
    },
}

/// A user message accepted while the provider was still answering this turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowUp {
    pub after_items: usize,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Picture>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    /// What the user sent. `None` for a turn the agent started unprompted.
    pub prompt: Option<String>,
    /// What the user showed with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Picture>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub question_answers: Vec<AttachedAnswer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub followups: Vec<FollowUp>,
    pub state: TurnState,
    /// Why it was cut off, if anything said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Shared, so a delta that follows a snapshot copies only the block it extends.
    #[serde(with = "shared")]
    pub items: Vec<Arc<Item>>,
}

impl Turn {
    /// The accepted user follow-ups before each agent item, including those
    /// after the last item. Unaccepted queue entries never enter the transcript.
    pub fn entries(
        &self,
    ) -> impl DoubleEndedIterator<Item = (usize, std::ops::Range<usize>, Option<&Arc<Item>>)> {
        (0..=self.items.len()).map(|n| {
            let start = self.followups.partition_point(|f| f.after_items < n);
            let end = if n == self.items.len() {
                self.followups.len()
            } else {
                start + self.followups[start..].partition_point(|f| f.after_items == n)
            };
            (n, start..end, self.items.get(n))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnState {
    Queued,
    Running { interrupt_requested: bool },
    Finished(Outcome),
}

impl TurnState {
    /// How an open turn ends when its process does. The user may have stopped it,
    /// and an agent that ignores Stop is ended with its process.
    pub fn without_process(&self) -> Outcome {
        match self {
            Self::Finished(outcome) => outcome.clone(),
            Self::Running {
                interrupt_requested: true,
            } => Outcome::Interrupted,
            Self::Queued | Self::Running { .. } => Outcome::Abandoned,
        }
    }
}

/// One block of a turn's transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub block: BlockId,
    pub state: BlockState,
    pub content: ItemContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockState {
    Streaming,
    /// Settled by the agent. The content is authoritative.
    Completed,
    /// Cut off: the agent settled it as aborted, or its turn ended first.
    Aborted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemContent {
    Text(String),
    Thinking(String),
    ToolCall(ToolCall),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub call: ToolCallId,
    pub name: String,
    pub input: ToolInput,
    pub result: Option<ToolResult>,
    /// The user said no to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub declined: bool,
    /// It asked for permission, and the request closed without an answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unanswered: bool,
    /// What the user chose for each question that it asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<String>,
    /// What the subagent that it started said and did.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "shared")]
    pub work: Vec<Arc<Item>>,
}

impl ToolCall {
    pub fn new(call: ToolCallId, name: String, input: ToolInput) -> Self {
        Self {
            call,
            name,
            input,
            result: None,
            declined: false,
            unanswered: false,
            answers: Vec::new(),
            work: Vec::new(),
        }
    }

    /// Whether it was kept from running. A result that is no error proves that
    /// it did run.
    pub fn refused(&self) -> bool {
        (self.declined || self.unanswered) && self.result.as_ref().is_none_or(|r| r.is_error)
    }

    /// The files the call names, as the agent wrote them. None until its input is complete.
    pub fn files(&self) -> Vec<&str> {
        let ToolInput::Complete(input) = &self.input else {
            return Vec::new();
        };
        let files = claude::files(input);
        files.chain(codex::items::files(input)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolInput {
    /// The input as JSON text, as far as it has streamed.
    Partial(String),
    Complete(#[serde(deserialize_with = "deserialize_tool_input")] Value),
}

// What Globe saves has more enclosing objects than a CLI reply. Parse the input
// separately so it gets the same JSON depth limit without disabling the limit.
fn deserialize_tool_input<'de, D: serde::Deserializer<'de>>(data: D) -> Result<Value, D::Error> {
    let raw = Box::<serde_json::value::RawValue>::deserialize(data)?;
    serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResult {
    pub output: String,
    pub is_error: bool,
}

/// Public history only. An unfinished tool has no result and cannot run here.
pub enum ImportedItem {
    Text(String),
    Tool {
        name: String,
        input: Value,
        result: Option<ToolResult>,
    },
}

/// A request to the user that is still open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: RequestId,
    /// Distinguishes a reissued request with an identical provider ID and body.
    #[serde(default)]
    pub opened_at: u64,
    pub call: ToolCallId,
    pub ask: Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Idle,
    Working,
    WaitingOnUser,
    Interrupting,
    /// No turn is open, and something still runs in the background.
    Background,
    Exited,
}

/// Counts of events that did not fit. All zero for a well-formed stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostics {
    /// Blocks whose streamed content disagreed with how they completed.
    pub discrepancies: u64,
    pub unrecognized: u64,
    /// Events naming a block, tool call, request or turn the session lacks.
    pub unmatched: u64,
}

/// Reads and writes a shared list as a plain one.
mod shared {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    pub fn serialize<T: Serialize, S: Serializer>(
        list: &[Arc<T>],
        out: S,
    ) -> Result<S::Ok, S::Error> {
        out.collect_seq(list.iter().map(|value| &**value))
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        data: D,
    ) -> Result<Vec<Arc<T>>, D::Error> {
        let list = Vec::<T>::deserialize(data)?;
        Ok(list.into_iter().map(Arc::new).collect())
    }
}

/// The turns, shared with every snapshot of the session. A change copies a
/// turn or block only while a snapshot still holds it.
#[derive(Debug, Clone, Default)]
struct Turns {
    list: Vec<Arc<Turn>>,
    /// Every turn before this index has finished, and a finished turn stays so.
    first_open: usize,
    /// The largest block id in any turn. The decoders hand ids out in rising
    /// order, so this tells a new block without a search.
    last_block: Option<BlockId>,
}

impl Serialize for Turns {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        shared::serialize(&self.list, out)
    }
}

impl<'de> Deserialize<'de> for Turns {
    fn deserialize<D: serde::Deserializer<'de>>(data: D) -> Result<Self, D::Error> {
        let list: Vec<Arc<Turn>> = shared::deserialize(data)?;
        let last_block = list.iter().filter_map(|turn| last_block(&turn.items)).max();
        let mut turns = Self {
            list,
            first_open: 0,
            last_block,
        };
        turns.skip_finished();
        Ok(turns)
    }
}

/// The largest block id in these items and in the work of their subagents.
fn last_block(items: &[Arc<Item>]) -> Option<BlockId> {
    let largest = |item: &Arc<Item>| match &item.content {
        ItemContent::ToolCall(call) => last_block(&call.work).max(Some(item.block)),
        _ => Some(item.block),
    };
    items.iter().filter_map(largest).max()
}

/// The way down to a call: its place among these items, or the place of the
/// call whose subagent made it, and so on.
fn path_to(items: &[Arc<Item>], wanted: &ToolCallId) -> Option<Vec<usize>> {
    items.iter().enumerate().rev().find_map(|(i, item)| {
        let ItemContent::ToolCall(call) = &item.content else {
            return None;
        };
        if call.call == *wanted {
            return Some(vec![i]);
        }
        let mut path = path_to(&call.work, wanted)?;
        path.insert(0, i);
        Some(path)
    })
}

impl Turns {
    fn turn_mut(&mut self, index: usize) -> &mut Turn {
        Arc::make_mut(&mut self.list[index])
    }

    fn push(&mut self, prompt: Option<String>, pictures: Vec<Picture>) {
        self.list.push(Arc::new(Turn {
            prompt,
            pictures,
            question_answers: Vec::new(),
            followups: Vec::new(),
            state: TurnState::Queued,
            reason: None,
            items: Vec::new(),
        }));
    }

    /// The first turn in this state. Not for finished turns.
    fn open_position(&self, wanted: impl Fn(&TurnState) -> bool) -> Option<usize> {
        let mut open = self.list[self.first_open..].iter();
        Some(self.first_open + open.position(|t| wanted(&t.state))?)
    }

    fn skip_finished(&mut self) {
        let open = self.list[self.first_open..]
            .iter()
            .position(|t| !matches!(t.state, TurnState::Finished(_)));
        self.first_open = open.map_or(self.list.len(), |i| self.first_open + i);
    }

    fn finish(&mut self, index: usize, outcome: Outcome) {
        let turn = self.turn_mut(index);
        turn.state = TurnState::Finished(outcome);
        for item in &mut turn.items {
            if item.state == BlockState::Streaming {
                Arc::make_mut(item).state = BlockState::Aborted;
            }
        }
        self.skip_finished();
    }

    fn position(&self, block: BlockId) -> Option<(usize, usize)> {
        if self.last_block.is_none_or(|last| block > last) {
            return None;
        }
        self.find(|item| item.block == block)
    }

    /// The newest item that matches.
    fn find(&self, wanted: impl Fn(&Item) -> bool) -> Option<(usize, usize)> {
        self.list.iter().enumerate().rev().find_map(|(t, turn)| {
            let item = turn.items.iter().rposition(|item| wanted(item))?;
            Some((t, item))
        })
    }

    /// The turn with this call in it, or in the work of a subagent.
    fn turn_of(&self, call: &ToolCallId) -> Option<(usize, Vec<usize>)> {
        let mut turns = self.list.iter().enumerate().rev();
        turns.find_map(|(t, turn)| Some((t, path_to(&turn.items, call)?)))
    }

    fn call_mut(&mut self, call: &ToolCallId) -> Option<&mut ToolCall> {
        let (turn, path) = self.turn_of(call)?;
        let mut items = &mut self.turn_mut(turn).items;
        let (last, above) = path.split_last()?;
        for i in above {
            let ItemContent::ToolCall(parent) = &mut Arc::make_mut(&mut items[*i]).content else {
                return None;
            };
            items = &mut parent.work;
        }
        match &mut Arc::make_mut(&mut items[*last]).content {
            ItemContent::ToolCall(call) => Some(call),
            _ => None,
        }
    }

    fn item_mut(&mut self, (turn, item): (usize, usize)) -> &mut Item {
        Arc::make_mut(&mut self.turn_mut(turn).items[item])
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Rewind {
    first: usize,
    end: usize,
    revision: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    next_seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rewinds: Vec<Rewind>,
    info: Option<SessionInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal: Option<crate::goals::Goal>,
    process: Process,
    turns: Turns,
    // These end with the process, so a loaded session has none.
    #[serde(skip)]
    requests: Vec<Request>,
    #[serde(skip)]
    background: Vec<Task>,
    #[serde(skip)]
    retry: Option<Retry>,
    /// The call that each open request is about. These are saved, so that an
    /// answer replayed after a snapshot still finds its call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    asked: Vec<(RequestId, ToolCallId)>,
    /// The pictures of a prompt whose own event has not come yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attached: Vec<Picture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<Context>,
    diagnostics: Diagnostics,
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    /// What was said before a turn, for a thread that goes on from there. Nothing
    /// runs in it, and its blocks keep their numbers.
    pub fn before(&self, turn: usize) -> Self {
        let mut turns = Turns {
            list: self.turns.list.iter().take(turn).cloned().collect(),
            first_open: 0,
            last_block: self.turns.last_block,
        };
        turns.skip_finished();
        Self {
            next_seq: self.next_seq,
            info: self.info.clone(),
            process: Process::Exited { code: None },
            turns,
            ..Self::default()
        }
    }

    /// The same thread with a shorter transcript. Invalidate both the previous
    /// provider session and every incremental reader's cursor.
    pub fn rewound_before(&self, turn: usize) -> Self {
        let mut kept = self.before(turn);
        kept.info = None;
        kept.next_seq = self.next_seq.saturating_add(1);
        // A second rewind can happen before the first discarded suffix is
        // filled. Remember the furthest occupied slot, including that suffix.
        let end = self
            .turns
            .list
            .len()
            .max(self.rewinds.last().map_or(0, |r| r.end));
        let prefix = self.rewinds.partition_point(|r| r.first < turn);
        kept.rewinds.extend_from_slice(&self.rewinds[..prefix]);
        kept.rewinds.push(Rewind {
            first: turn,
            end,
            revision: kept.next_seq,
        });
        kept
    }

    /// Only reused turn positions need a revision. A fork has a new thread ID.
    pub fn turn_revision(&self, turn: usize) -> Option<u64> {
        let index = self.rewinds.partition_point(|r| r.first <= turn);
        let rewind = self.rewinds.get(index.checked_sub(1)?)?;
        (turn < rewind.end).then_some(rewind.revision)
    }

    pub fn apply(&mut self, event: Event) -> Seq {
        let seq = Seq(self.next_seq);
        self.next_seq = self.next_seq.saturating_add(1);
        // Before the request closes, while it still names its call.
        if let Event::QuestionAnswered(answer) = &event
            && let Some(call) = self.asked_about(&answer.request)
        {
            call.answers = answer.labels();
        }
        if let Event::Sent(Command::Answer { request, decision }) = &event
            && let Some(call) = self.asked_about(request)
        {
            match decision {
                Decision::Deny { .. } => call.declined = true,
                Decision::Allow { input } => {
                    call.answers = claude::answers(input).unwrap_or_default();
                }
                Decision::AllowForSession { .. } => {}
            }
        }
        if matches!(
            event,
            Event::BlockStarted { .. }
                | Event::BlockDelta { .. }
                | Event::BlockCompleted { .. }
                | Event::TurnFinished { .. }
                | Event::ProcessExited { .. }
        ) {
            self.retry = None;
        }
        match event.request_expiry() {
            RequestExpiry::One(id) => {
                if matches!(event, Event::RequestWithdrawn { .. })
                    && let Some(call) = self.asked_about(id)
                {
                    call.unanswered = true;
                }
                self.close_request(id);
            }
            RequestExpiry::All => {
                self.requests.clear();
                for (_, call) in std::mem::take(&mut self.asked) {
                    if let Some(call) = self.turns.call_mut(&call) {
                        call.unanswered = true;
                    }
                }
            }
            RequestExpiry::None => {}
        }
        match event {
            Event::QuestionAnswered(answer) => {
                if let Some(i) = self.running_index().or_else(|| self.oldest_queued()) {
                    self.turns.turn_mut(i).question_answers.push(answer);
                }
            }
            Event::GoalChanged(goal) => self.goal = goal,
            Event::Attached { pictures } => self.attached = pictures,
            Event::Sent(Command::Prompt(text)) => {
                let pictures = std::mem::take(&mut self.attached);
                self.turns.push(Some(text), pictures);
            }
            Event::Sent(Command::Steer { text, .. }) => {
                let pictures = std::mem::take(&mut self.attached);
                if let Some(index) = self.running_index() {
                    let turn = self.turns.turn_mut(index);
                    turn.followups.push(FollowUp {
                        after_items: turn.items.len(),
                        text,
                        pictures,
                    });
                } else {
                    self.diagnostics.unmatched += 1;
                }
            }
            Event::Sent(Command::Answer { .. }) | Event::RequestWithdrawn { .. } => {}
            Event::Sent(Command::Interrupt) => {
                if let Some(TurnState::Running {
                    interrupt_requested,
                }) = self
                    .running_index()
                    .map(|i| &mut self.turns.turn_mut(i).state)
                {
                    *interrupt_requested = true;
                }
            }
            Event::TurnStarted {
                session,
                model,
                cwd,
            } => {
                // A new session of the provider has read nothing yet.
                if self.info.as_ref().is_some_and(|info| info.id != session) {
                    self.context = None;
                    self.goal = None;
                }
                self.info = Some(SessionInfo {
                    id: session,
                    model,
                    cwd,
                });
                self.current_turn();
            }
            Event::BlockStarted { block, kind } => self.block_started(block, kind),
            Event::BlockDelta { block, text } => self.block_delta(block, &text),
            Event::BlockCompleted {
                block,
                content,
                aborted,
            } => self.block_completed(block, content, aborted),
            Event::ToolFinished {
                call,
                output,
                is_error,
            } => self.tool_finished(&call, ToolResult { output, is_error }),
            Event::RequestOpened { request, call, ask } => {
                self.asked.push((request.clone(), call.clone()));
                self.requests.push(Request {
                    id: request,
                    opened_at: seq.0,
                    call,
                    ask,
                });
            }
            Event::TurnFinished { outcome } => {
                let index = self.running_index().or_else(|| self.oldest_queued());
                match index {
                    Some(i) => self.turns.finish(i, outcome),
                    None => self.diagnostics.unmatched += 1,
                }
            }
            Event::SubagentBlock {
                parent,
                block,
                content,
                aborted,
            } => self.subagent_block(&parent, block, content, aborted),
            Event::Background { tasks } => self.background = tasks,
            Event::Retrying(retry) => self.retry = Some(retry),
            Event::TurnUnprompted => self.take_back_prompt(),
            Event::ResumeFailed | Event::Stopped => {}
            Event::ProcessStarted => {
                self.process = Process::Running;
                // The last one can end between these and their prompt.
                self.attached.clear();
            }
            Event::ProcessExited { code } => {
                self.process = Process::Exited { code };
                self.background.clear();
                while let Some(turn) = self.turns.list.get(self.turns.first_open) {
                    let outcome = turn.state.without_process();
                    self.turns.finish(self.turns.first_open, outcome);
                }
            }
            Event::CutOff { reason } => match self.turn_open() {
                true => self.turns.turn_mut(self.turns.first_open).reason = Some(reason),
                false => self.diagnostics.unmatched += 1,
            },
            Event::ContextUsed {
                model,
                used,
                window,
            } => {
                let known = self.context.take().filter(|known| known.model == model);
                self.context = Some(Context {
                    model,
                    used,
                    window: window.or(known.and_then(|known| known.window)),
                });
            }
            Event::Unrecognized { .. } => self.diagnostics.unrecognized += 1,
        }
        seq
    }

    /// What a copy of this session needs beside the serialized one.
    pub fn passing(&self) -> Passing {
        Passing {
            requests: self.requests.clone(),
            background: self.background.clone(),
            retry: self.retry.clone(),
        }
    }

    /// Gives a copy what the session it was made from has beside its turns.
    pub fn with_passing(mut self, passing: Passing) -> Self {
        Passing {
            requests: self.requests,
            background: self.background,
            retry: self.retry,
        } = passing;
        self
    }

    /// A complete text exchange, as saved by the native CLI histories.
    pub fn import_exchange(&mut self, prompt: String, reply: String) {
        let text = (!reply.is_empty()).then_some(ImportedItem::Text(reply));
        self.import_turn(prompt, text, Outcome::Completed);
    }

    /// Store settled facts. Allocate local block and call IDs so repeated source
    /// IDs cannot finish a different call or collide across imported turns.
    pub fn import_turn(
        &mut self,
        prompt: String,
        items: impl IntoIterator<Item = ImportedItem>,
        outcome: Outcome,
    ) {
        self.apply(Event::Sent(Command::Prompt(prompt)));
        for item in items {
            let number = self.next_block_number();
            let block = BlockId::new(number);
            match item {
                ImportedItem::Text(text) => self.apply(Event::BlockCompleted {
                    block,
                    content: BlockContent::Text(text),
                    aborted: false,
                }),
                ImportedItem::Tool {
                    name,
                    input,
                    result,
                } => {
                    let call = ToolCallId::new(format!("history-{number}"));
                    self.apply(Event::BlockCompleted {
                        block,
                        content: BlockContent::ToolCall {
                            call: call.clone(),
                            name,
                            input,
                        },
                        aborted: result.is_none(),
                    });
                    let Some(ToolResult { output, is_error }) = result else {
                        continue;
                    };
                    self.apply(Event::ToolFinished {
                        call,
                        output,
                        is_error,
                    })
                }
            };
        }
        self.apply(Event::TurnFinished { outcome });
    }

    /// The pictures of the prompt whose event comes next.
    pub fn attached(&self) -> &[Picture] {
        &self.attached
    }

    /// How many events this session has taken in. It only grows.
    pub fn event_count(&self) -> u64 {
        self.next_seq
    }

    pub fn goal(&self) -> Option<&crate::goals::Goal> {
        self.goal.as_ref()
    }

    /// `None` until the first turn starts.
    pub fn info(&self) -> Option<&SessionInfo> {
        self.info.as_ref()
    }

    pub fn process(&self) -> Process {
        self.process
    }

    pub(crate) fn next_block_number(&self) -> u64 {
        self.turns.last_block.map_or(0, BlockId::next_number)
    }

    pub fn turns(&self) -> &[Arc<Turn>] {
        &self.turns.list
    }

    /// Open requests, oldest first.
    pub fn requests(&self) -> &[Request] {
        &self.requests
    }

    /// A request closes when it is answered or withdrawn, or the process ends.
    /// The host must not answer a closed request.
    pub fn request(&self, id: &RequestId) -> Option<&Request> {
        self.requests.iter().find(|r| r.id == *id)
    }

    /// What still runs in the background, oldest first.
    pub fn background(&self) -> &[Task] {
        &self.background
    }

    /// Why the running reply waits. It ends with the next thing the agent says.
    pub fn retry(&self) -> Option<&Retry> {
        self.retry.as_ref()
    }

    /// How full the session was at its last request, if the agent has said.
    pub fn context(&self) -> Option<&Context> {
        self.context.as_ref()
    }

    /// The first turn with a call that still runs in the background. It can
    /// change, although it has finished.
    pub fn background_turn(&self) -> Option<usize> {
        let calls = self.background.iter().filter_map(|task| task.call.as_ref());
        calls
            .filter_map(|call| Some(self.turns.turn_of(call)?.0))
            .min()
    }

    pub fn diagnostics(&self) -> Diagnostics {
        self.diagnostics
    }

    /// Whether a turn runs or waits to.
    pub fn turn_open(&self) -> bool {
        self.turns.first_open < self.turns.list.len()
    }

    pub fn status(&self) -> Status {
        if matches!(self.process, Process::Exited { .. }) {
            return Status::Exited;
        }
        let running = self.running_index().map(|i| {
            self.turns.list[i].state
                == TurnState::Running {
                    interrupt_requested: true,
                }
        });
        match running {
            // Once the user has interrupted, nothing is waiting on them.
            Some(true) => Status::Interrupting,
            Some(false) if !self.requests.is_empty() => Status::WaitingOnUser,
            Some(false) => Status::Working,
            None if !self.requests.is_empty() => Status::WaitingOnUser,
            None if self.oldest_queued().is_some() => Status::Working,
            None if !self.background.is_empty() => Status::Background,
            None => Status::Idle,
        }
    }

    fn running_index(&self) -> Option<usize> {
        self.turns
            .open_position(|state| matches!(state, TurnState::Running { .. }))
    }

    fn oldest_queued(&self) -> Option<usize> {
        self.turns
            .open_position(|state| *state == TurnState::Queued)
    }

    /// The running turn. With none running, starts the oldest queued turn, or
    /// an unprompted one if none is queued.
    fn current_turn(&mut self) -> &mut Turn {
        let index = match self.running_index().or_else(|| self.oldest_queued()) {
            Some(i) => i,
            None => {
                self.turns.push(None, Vec::new());
                self.turns.list.len() - 1
            }
        };
        let turn = self.turns.turn_mut(index);
        if turn.state == TurnState::Queued {
            turn.state = TurnState::Running {
                interrupt_requested: false,
            };
        }
        turn
    }

    /// Leaves the running turn without its prompt, and lets that wait behind it.
    fn take_back_prompt(&mut self) {
        let Some(running) = self.running_index() else {
            return;
        };
        let turn = self.turns.turn_mut(running);
        let mut pictures = std::mem::take(&mut turn.pictures);
        let mut prompt = turn.prompt.take();
        if prompt.is_none() {
            return;
        }
        for i in running + 1..self.turns.list.len() {
            let turn = self.turns.turn_mut(i);
            std::mem::swap(&mut turn.prompt, &mut prompt);
            std::mem::swap(&mut turn.pictures, &mut pictures);
        }
        self.turns.push(prompt, pictures);
    }

    /// Goes under the call that started the subagent, in whichever turn that is.
    /// It must not pass for the main agent's words, or start a turn.
    fn subagent_block(
        &mut self,
        parent: &ToolCallId,
        block: BlockId,
        content: BlockContent,
        aborted: bool,
    ) {
        self.turns.last_block = self.turns.last_block.max(Some(block));
        let Some(call) = self.turns.call_mut(parent) else {
            self.diagnostics.unmatched += 1;
            return;
        };
        call.work.push(Arc::new(Item {
            block,
            state: match aborted {
                true => BlockState::Aborted,
                false => BlockState::Completed,
            },
            content: settle(content, None),
        }));
    }

    fn push_item(&mut self, item: Item) {
        self.turns.last_block = self.turns.last_block.max(Some(item.block));
        self.current_turn().items.push(Arc::new(item));
    }

    /// The calls that wait for the user to allow them.
    pub fn asking(&self) -> impl Iterator<Item = &ToolCallId> {
        self.asked.iter().map(|(_, call)| call)
    }

    /// The call that an open request is about, if the transcript has it.
    fn asked_about(&mut self, id: &RequestId) -> Option<&mut ToolCall> {
        let (_, call) = self.asked.iter().find(|(asked, _)| asked == id)?;
        self.turns.call_mut(call)
    }

    fn close_request(&mut self, id: &RequestId) {
        if let Some(i) = self.requests.iter().position(|r| r.id == *id) {
            self.requests.remove(i);
        }
        match self.asked.iter().position(|(asked, _)| asked == id) {
            Some(i) => {
                self.asked.remove(i);
            }
            None => self.diagnostics.unmatched += 1,
        }
    }

    fn block_started(&mut self, block: BlockId, kind: BlockKind) {
        if self.turns.position(block).is_some() {
            self.diagnostics.discrepancies += 1;
            return;
        }
        let content = match kind {
            BlockKind::Text => ItemContent::Text(String::new()),
            BlockKind::Thinking => ItemContent::Thinking(String::new()),
            BlockKind::ToolCall { call, name } => {
                let input = ToolInput::Partial(String::new());
                ItemContent::ToolCall(ToolCall::new(call, name, input))
            }
        };
        self.push_item(Item {
            block,
            state: BlockState::Streaming,
            content,
        });
    }

    fn block_delta(&mut self, block: BlockId, text: &str) {
        let Some(at) = self.turns.position(block) else {
            self.diagnostics.unmatched += 1;
            return;
        };
        let item = self.turns.item_mut(at);
        match (item.state, &mut item.content) {
            (
                BlockState::Streaming,
                ItemContent::Text(so_far)
                | ItemContent::Thinking(so_far)
                | ItemContent::ToolCall(ToolCall {
                    input: ToolInput::Partial(so_far),
                    ..
                }),
            ) => so_far.push_str(text),
            _ => self.diagnostics.discrepancies += 1,
        }
    }

    fn block_completed(&mut self, block: BlockId, content: BlockContent, aborted: bool) {
        let state = if aborted {
            BlockState::Aborted
        } else {
            BlockState::Completed
        };
        let Some(at) = self.turns.position(block) else {
            let content = settle(content, None);
            self.push_item(Item {
                block,
                state,
                content,
            });
            return;
        };
        let item = self.turns.item_mut(at);
        if item.state != BlockState::Streaming || !streamed_matches(&item.content, &content) {
            self.diagnostics.discrepancies += 1;
        }
        let streamed = std::mem::replace(&mut item.content, ItemContent::Text(String::new()));
        item.content = settle(content, Some(streamed));
        item.state = state;
    }

    fn tool_finished(&mut self, call: &ToolCallId, result: ToolResult) {
        match self.turns.call_mut(call) {
            Some(call) => call.result = Some(result),
            None => self.diagnostics.unmatched += 1,
        }
    }
}

/// The content a block ends with. A call keeps what happened to it meanwhile.
fn settle(content: BlockContent, streamed: Option<ItemContent>) -> ItemContent {
    match content {
        BlockContent::Text(text) => ItemContent::Text(text),
        BlockContent::Thinking(text) => ItemContent::Thinking(text),
        BlockContent::ToolCall { call, name, input } => {
            let input = ToolInput::Complete(input);
            ItemContent::ToolCall(match streamed {
                Some(ItemContent::ToolCall(old)) => ToolCall {
                    call,
                    name,
                    input,
                    ..old
                },
                _ => ToolCall::new(call, name, input),
            })
        }
    }
}

/// Whether what streamed into a block agrees with the content it completed
/// with. A tool call that streamed no input has nothing to disagree with.
fn streamed_matches(streamed: &ItemContent, completed: &BlockContent) -> bool {
    match (streamed, completed) {
        (ItemContent::Text(a), BlockContent::Text(b))
        | (ItemContent::Thinking(a), BlockContent::Thinking(b)) => a == b,
        (ItemContent::ToolCall(c), BlockContent::ToolCall { call, name, input }) => {
            let ToolInput::Partial(text) = &c.input else {
                return false;
            };
            c.call == *call
                && c.name == *name
                && (text.is_empty()
                    || serde_json::from_str::<Value>(text)
                        .is_ok_and(|v| v == *input || v == claude::as_streamed(name, input)))
        }
        _ => false,
    }
}
