//! What happened to one agent session, in terms that fit any agent.
//!
//! [`Session::apply`] is the only way state changes, and it numbers every
//! event. Everything else is a read.

use serde::{Deserialize, Serialize};
use serde_json::Value;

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

/// Names one block of a reply. Opaque: the decoder assigns it, unique within
/// one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockId(u64);

impl BlockId {
    pub(crate) fn new(n: u64) -> Self {
        Self(n)
    }

    pub(crate) fn next_number(self) -> u64 {
        self.0 + 1
    }
}

/// What the host sends to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Prompt(String),
    Answer {
        request: RequestId,
        decision: Decision,
    },
    Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Run the tool with this input.
    Allow {
        input: Value,
    },
    Deny {
        message: String,
    },
}

/// Everything that can happen to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Sent(Command),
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
    /// A new process took over the session, as when it is resumed.
    ProcessStarted,
    ProcessExited {
        code: Option<i32>,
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
            Self::Sent(Command::Answer { request, .. }) | Self::RequestWithdrawn { request } => {
                RequestExpiry::One(request)
            }
            Self::TurnFinished { .. } | Self::ProcessExited { .. } => RequestExpiry::All,
            _ => RequestExpiry::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Text,
    Thinking,
    ToolCall { call: ToolCallId, name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockContent {
    Text(String),
    Thinking(String),
    ToolCall {
        call: ToolCallId,
        name: String,
        input: Value,
    },
}

/// What a request asks of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Permission {
        tool: String,
        input: Value,
        description: Option<String>,
    },
    /// The agent's questions, and the tool input they came in, which an answer
    /// builds on.
    Question {
        questions: Vec<Question>,
        input: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub header: Option<String>,
    pub options: Vec<Choice>,
    pub multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    /// What the user sent. `None` for a turn the agent started unprompted.
    pub prompt: Option<String>,
    pub state: TurnState,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnState {
    Queued,
    Running { interrupt_requested: bool },
    Finished(Outcome),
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolInput {
    /// The input as JSON text, as far as it has streamed.
    Partial(String),
    Complete(#[serde(deserialize_with = "deserialize_tool_input")] Value),
}

// The snapshot has more enclosing objects than a CLI reply. Parse the input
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

/// A request to the user that is still open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: RequestId,
    pub call: ToolCallId,
    pub ask: Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Idle,
    Working,
    WaitingOnUser,
    Interrupting,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    next_seq: u64,
    info: Option<SessionInfo>,
    process: Process,
    turns: Vec<Turn>,
    // Requests can only be answered during the turn that opened them.
    #[serde(skip)]
    requests: Vec<Request>,
    diagnostics: Diagnostics,
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, event: Event) -> Seq {
        let seq = Seq(self.next_seq);
        self.next_seq += 1;
        match event.request_expiry() {
            RequestExpiry::One(id) => self.close_request(id),
            RequestExpiry::All => self.requests.clear(),
            RequestExpiry::None => {}
        }
        match event {
            Event::Sent(Command::Prompt(text)) => self.turns.push(Turn {
                prompt: Some(text),
                state: TurnState::Queued,
                items: Vec::new(),
            }),
            Event::Sent(Command::Answer { .. }) | Event::RequestWithdrawn { .. } => {}
            Event::Sent(Command::Interrupt) => {
                if let Some(TurnState::Running {
                    interrupt_requested,
                }) = self.running_index().map(|i| &mut self.turns[i].state)
                {
                    *interrupt_requested = true;
                }
            }
            Event::TurnStarted {
                session,
                model,
                cwd,
            } => {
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
            Event::RequestOpened { request, call, ask } => self.requests.push(Request {
                id: request,
                call,
                ask,
            }),
            Event::TurnFinished { outcome } => {
                let index = self.running_index().or_else(|| self.oldest_queued());
                match index {
                    Some(i) => finish(&mut self.turns[i], outcome),
                    None => self.diagnostics.unmatched += 1,
                }
            }
            Event::ProcessStarted => self.process = Process::Running,
            Event::ProcessExited { code } => {
                self.process = Process::Exited { code };
                for turn in &mut self.turns {
                    if !matches!(turn.state, TurnState::Finished(_)) {
                        finish(turn, Outcome::Abandoned);
                    }
                }
            }
            Event::Unrecognized { .. } => self.diagnostics.unrecognized += 1,
        }
        seq
    }

    /// Replay a saved exchange without reviving tool calls or permission requests.
    pub fn import_exchange(&mut self, prompt: String, reply: String) {
        let block = BlockId::new(self.next_block_number());
        self.apply(Event::Sent(Command::Prompt(prompt)));
        if !reply.is_empty() {
            self.apply(Event::BlockCompleted {
                block,
                content: BlockContent::Text(reply),
                aborted: false,
            });
        }
        self.apply(Event::TurnFinished {
            outcome: Outcome::Completed,
        });
    }

    /// `None` until the first turn starts.
    pub fn info(&self) -> Option<&SessionInfo> {
        self.info.as_ref()
    }

    pub fn process(&self) -> Process {
        self.process
    }

    pub(crate) fn next_block_number(&self) -> u64 {
        self.turns
            .iter()
            .flat_map(|turn| &turn.items)
            .map(|item| item.block.next_number())
            .max()
            .unwrap_or(0)
    }

    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }

    /// Open requests, oldest first.
    pub fn requests(&self) -> &[Request] {
        &self.requests
    }

    /// A request closes when it is answered, withdrawn or its turn ends.
    /// The host must not answer a closed request.
    pub fn request(&self, id: &RequestId) -> Option<&Request> {
        self.requests.iter().find(|r| r.id == *id)
    }

    pub fn diagnostics(&self) -> Diagnostics {
        self.diagnostics
    }

    pub fn status(&self) -> Status {
        if matches!(self.process, Process::Exited { .. }) {
            return Status::Exited;
        }
        let running = self.turns.iter().find_map(|t| match t.state {
            TurnState::Running {
                interrupt_requested,
            } => Some(interrupt_requested),
            _ => None,
        });
        match running {
            // Once the user has interrupted, nothing is waiting on them.
            Some(true) => Status::Interrupting,
            Some(false) if !self.requests.is_empty() => Status::WaitingOnUser,
            Some(false) => Status::Working,
            None if self.oldest_queued().is_some() => Status::Working,
            None => Status::Idle,
        }
    }

    fn running_index(&self) -> Option<usize> {
        self.turns
            .iter()
            .position(|t| matches!(t.state, TurnState::Running { .. }))
    }

    fn oldest_queued(&self) -> Option<usize> {
        self.turns.iter().position(|t| t.state == TurnState::Queued)
    }

    /// The running turn. With none running, starts the oldest queued turn, or
    /// an unprompted one if none is queued.
    fn current_turn(&mut self) -> &mut Turn {
        let index = match self.running_index().or_else(|| self.oldest_queued()) {
            Some(i) => i,
            None => {
                self.turns.push(Turn {
                    prompt: None,
                    state: TurnState::Queued,
                    items: Vec::new(),
                });
                self.turns.len() - 1
            }
        };
        let turn = &mut self.turns[index];
        if turn.state == TurnState::Queued {
            turn.state = TurnState::Running {
                interrupt_requested: false,
            };
        }
        turn
    }

    fn close_request(&mut self, id: &RequestId) {
        match self.requests.iter().position(|r| r.id == *id) {
            Some(i) => {
                self.requests.remove(i);
            }
            None => self.diagnostics.unmatched += 1,
        }
    }

    fn block_started(&mut self, block: BlockId, kind: BlockKind) {
        if find_item(&mut self.turns, block).is_some() {
            self.diagnostics.discrepancies += 1;
            return;
        }
        let content = match kind {
            BlockKind::Text => ItemContent::Text(String::new()),
            BlockKind::Thinking => ItemContent::Thinking(String::new()),
            BlockKind::ToolCall { call, name } => ItemContent::ToolCall(ToolCall {
                call,
                name,
                input: ToolInput::Partial(String::new()),
                result: None,
            }),
        };
        self.current_turn().items.push(Item {
            block,
            state: BlockState::Streaming,
            content,
        });
    }

    fn block_delta(&mut self, block: BlockId, text: &str) {
        let Some(item) = find_item(&mut self.turns, block) else {
            self.diagnostics.unmatched += 1;
            return;
        };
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
        let Some(item) = find_item(&mut self.turns, block) else {
            let content = settle(content, None);
            self.current_turn().items.push(Item {
                block,
                state,
                content,
            });
            return;
        };
        if item.state != BlockState::Streaming || !streamed_matches(&item.content, &content) {
            self.diagnostics.discrepancies += 1;
        }
        let result = match &mut item.content {
            ItemContent::ToolCall(call) => call.result.take(),
            _ => None,
        };
        item.content = settle(content, result);
        item.state = state;
    }

    fn tool_finished(&mut self, call: &ToolCallId, result: ToolResult) {
        let found = self
            .turns
            .iter_mut()
            .rev()
            .flat_map(|t| t.items.iter_mut().rev())
            .find_map(|item| match &mut item.content {
                ItemContent::ToolCall(c) if c.call == *call => Some(c),
                _ => None,
            });
        match found {
            Some(c) => c.result = Some(result),
            None => self.diagnostics.unmatched += 1,
        }
    }
}

fn find_item(turns: &mut [Turn], block: BlockId) -> Option<&mut Item> {
    turns
        .iter_mut()
        .rev()
        .flat_map(|t| t.items.iter_mut().rev())
        .find(|item| item.block == block)
}

fn finish(turn: &mut Turn, outcome: Outcome) {
    turn.state = TurnState::Finished(outcome);
    for item in &mut turn.items {
        if item.state == BlockState::Streaming {
            item.state = BlockState::Aborted;
        }
    }
}

fn settle(content: BlockContent, result: Option<ToolResult>) -> ItemContent {
    match content {
        BlockContent::Text(text) => ItemContent::Text(text),
        BlockContent::Thinking(text) => ItemContent::Thinking(text),
        BlockContent::ToolCall { call, name, input } => ItemContent::ToolCall(ToolCall {
            call,
            name,
            input: ToolInput::Complete(input),
            result,
        }),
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
                    || serde_json::from_str::<Value>(text).is_ok_and(|v| v == *input))
        }
        _ => false,
    }
}
