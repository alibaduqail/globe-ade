//! Claude Code's stream-json lines. No other module knows a field name of
//! them.
//!
//! [`parse`] reads one line from stdout, and a [`Decoder`] turns it into
//! session events. [`encode`] writes a [`Command`] as a line for stdin.
//! [`list_models`], [`model_effort`] and [`plan_limits`] ask a process what it
//! offers and what is left of the user's plan.

mod goals;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::runtime::{ACCOUNTS, Own, Permissions};
use crate::session::{
    Ask, BlockContent, BlockId, BlockKind, Choice, Command, Decision, Event, Grant, Outcome,
    Question, RequestId, Retry, Session, SessionId, Task, TaskId, TaskWait, ToolCallId, Why,
};
use crate::usage::{FIVE_HOURS, Limit, Limits, Spent, Tokens};

/// How every Claude Code of ours starts, also one that only lists models.
///
/// In a folder that somebody else wrote, its `.claude/settings.json` can name a
/// command that prints the API key and a server for the requests. With `--print`
/// the CLI uses both before the first reply and asks nobody. So only what is the
/// user's own counts, and `own` says how much of that. Nothing of the project
/// comes along: no skill, command, agent, hook, MCP server or `CLAUDE.md`. If the
/// user allows it, [`instruct`] brings back the text of a project's `CLAUDE.md`,
/// and only that.
///
/// While an agent plans, which it can also begin by itself, the CLI has its own
/// reviewer answer for commands. That is what **Auto** means, so the others turn it
/// off and the user is asked.
///
/// The CLI also lets an agent write its long-term memory without a question. Every
/// later session reads that, also one in the terminal, so a text in a project could
/// plant something there. See [`memory_rule`].
///
/// It asks before it reads a file outside of its folder. What the user pasted into the
/// prompt can be such a file, and those in `pasted` need no question.
pub fn args(own: Own, permissions: Permissions, pasted: Option<&Path>) -> Vec<String> {
    args_with_skills(own, permissions, pasted, None, false)
}

pub(crate) fn args_with_skills(
    own: Own,
    permissions: Permissions,
    pasted: Option<&Path>,
    disabled: Option<&std::collections::BTreeSet<String>>,
    board: bool,
) -> Vec<String> {
    // Safe mode also turns off our bridge. A board reads no settings files and
    // gets only the server supplied by the host.
    let mut args = vec![
        "--print",
        "--setting-sources",
        if board { "" } else { "user" },
    ];
    match own {
        _ if board => args.extend([
            "--strict-mcp-config",
            "--allowedTools=mcp__globe",
            "--disallowedTools=Task,Agent,SendMessage,ListAgents",
        ]),
        Own::Nothing => args.extend(["--safe-mode", "--strict-mcp-config"]),
        Own::Skills => args.push("--strict-mcp-config"),
        Own::All => {}
    }
    let mut settings = serde_json::Map::new();
    if let Some(hidden) = disabled.filter(|names| !names.is_empty()) {
        let switches = hidden
            .iter()
            .map(|name| (name.clone(), json!("off")))
            .collect();
        settings.insert("skillOverrides".into(), Value::Object(switches));
    }
    if board || own == Own::Skills {
        settings.insert("disableAllHooks".into(), true.into());
    }
    if permissions != Permissions::Auto {
        settings.insert("useAutoModeDuringPlan".into(), false.into());
    }
    let mut rules = serde_json::Map::new();
    if let Some(answer) = memory_rule(own, permissions) {
        let folder = std::env::var("CLAUDE_CONFIG_DIR").ok();
        // A rule takes two slashes for the start of the disk.
        let folder = folder.map_or("~/.claude".into(), |folder| format!("/{folder}"));
        let rule = format!("Edit({folder}/projects/*/memory/**)");
        rules.insert(answer.into(), json!([rule]));
    }
    // In a rule, these signs would stand for other folders too.
    let plain = |folder: &&str| folder.starts_with('/') && !folder.contains(is_pattern);
    if let Some(folder) = pasted.and_then(Path::to_str).filter(plain) {
        rules.insert("allow".into(), json!([format!("Read(/{folder}/**)")]));
    }
    if !rules.is_empty() {
        settings.insert("permissions".into(), rules.into());
    }
    let settings = Value::Object(settings).to_string();
    // The CLI takes only the last of several.
    args.extend(["--settings", &settings]);
    args.extend([
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ]);
    args.into_iter().map(str::to_owned).collect()
}

fn is_pattern(sign: char) -> bool {
    matches!(
        sign,
        '*' | '?' | '[' | ']' | '{' | '}' | '(' | ')' | '!' | '\\'
    )
}

/// What happens when an agent wants to write its memory. Without the user's own
/// setup nothing of it is read, so nothing may be written either. With it, the user
/// is asked as before any other edit, except where they chose not to be.
fn memory_rule(own: Own, permissions: Permissions) -> Option<&'static str> {
    match (own, permissions) {
        (Own::Nothing, _) => Some("deny"),
        (_, Permissions::Plan | Permissions::Manual | Permissions::Edits) => Some("ask"),
        (_, Permissions::Auto | Permissions::Bypass) => None,
    }
}

/// One stdout line, parsed. A line of a type this module does not know still
/// parses, and decodes to [`Event::Unrecognized`].
#[derive(Debug)]
pub struct Incoming(Parsed);

#[derive(Debug)]
enum Parsed {
    Known(Wire),
    Unknown {
        kind: String,
        /// The id, if it is a request, which the CLI waits to have answered.
        request: Option<String>,
    },
}

impl Incoming {
    pub(crate) fn suggestion(&self) -> Option<(&str, &str)> {
        match &self.0 {
            Parsed::Known(Wire::PromptSuggestion {
                session_id,
                suggestion,
                parent_tool_use_id: None,
            }) => Some((session_id, suggestion)),
            _ => None,
        }
    }

    /// The id of the host's own request that this line answers.
    pub(crate) fn answers(&self) -> Option<&str> {
        match &self.0 {
            Parsed::Known(Wire::ControlResponse { response }) => Some(&response.request_id),
            _ => None,
        }
    }

    pub(crate) fn accepted(&self) -> bool {
        matches!(&self.0, Parsed::Known(Wire::ControlResponse { response })
            if response.subtype.as_deref() == Some("success"))
    }

    /// Whether this says no to [`instruct`].
    pub(crate) fn declines_instructions(&self) -> bool {
        matches!(&self.0, Parsed::Known(Wire::ControlResponse { response })
            if response.request_id == INSTRUCT && response.subtype.as_deref() == Some("error"))
    }

    /// The place in the session after this message of the main agent. A session can
    /// go on from there. See [`crate::runtime::Resume`].
    pub(crate) fn reached(&self) -> Option<&str> {
        match &self.0 {
            Parsed::Known(Wire::Assistant {
                uuid,
                parent_tool_use_id: None,
                aborted: false,
                is_api_error_message: false,
                ..
            }) => uuid.as_deref(),
            _ => None,
        }
    }

    /// The limits of the user's plan, if this says how much of them is used.
    pub(crate) fn limits(&self) -> Option<Limits> {
        match &self.0 {
            Parsed::Known(Wire::RateLimitEvent { rate_limit_info }) => rate_limit_info.limits(),
            _ => None,
        }
    }

    /// What each model used in the turn that this ends, subagents included.
    pub(crate) fn spent(&self) -> Vec<Spent> {
        let Parsed::Known(Wire::Result(result)) = &self.0 else {
            return Vec::new();
        };
        let models = result.model_usage_since_last_result.iter();
        let spent = models.map(|(model, used)| Spent {
            model: used.canonical_model.as_ref().unwrap_or(model).clone(),
            tokens: Tokens {
                input: used.input_tokens,
                output: used.output_tokens,
                cache_read: used.cache_read_input_tokens,
                cache_write: used.cache_creation_input_tokens,
            },
        });
        spent.filter(|spent| !spent.tokens.is_zero()).collect()
    }

    /// The answer to a request that this module does not know, without which the
    /// agent would wait for ever.
    pub(crate) fn refusal(&self) -> Option<String> {
        let Parsed::Unknown {
            request: Some(request),
            ..
        } = &self.0
        else {
            return None;
        };
        let line = HostWire::ControlResponse {
            response: Reply::Error {
                request_id: request.clone(),
                error: "Globe can't answer this request.".to_owned(),
            },
        };
        Some(serde_json::to_string(&line).expect("host lines hold only strings and JSON values"))
    }
}

/// The line is not JSON.
#[derive(Debug)]
pub struct NotJson(serde_json::Error);

impl fmt::Display for NotJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line is not JSON: {}", self.0)
    }
}

impl std::error::Error for NotJson {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

pub fn parse(line: &str) -> Result<Incoming, NotJson> {
    if let Ok(wire) = serde_json::from_str::<Wire>(line) {
        return Ok(Incoming(Parsed::Known(wire)));
    }
    let value: Value = serde_json::from_str(line).map_err(NotJson)?;
    let request = value["request_id"].as_str();
    let request = request.filter(|_| value["type"] == "control_request");
    Ok(Incoming(Parsed::Unknown {
        kind: kind_of(&value),
        request: request.map(str::to_owned),
    }))
}

/// Names a line this module does not know by its discriminating fields, such
/// as `system/files_persisted`.
fn kind_of(value: &Value) -> String {
    const PATHS: [&str; 7] = [
        "/type",
        "/subtype",
        "/event/type",
        "/event/delta/type",
        "/event/content_block/type",
        "/message/content/0/type",
        "/request/subtype",
    ];
    let parts: Vec<&str> = PATHS
        .iter()
        .filter_map(|path| value.pointer(path)?.as_str())
        .collect();
    if parts.is_empty() {
        "untyped".to_owned()
    } else {
        parts.join("/")
    }
}

/// Decoding state for one session: which wire block each [`BlockId`] names.
/// Keep one for the life of the session, so block ids never repeat.
#[derive(Debug, Default)]
pub struct Decoder {
    next_block: u64,
    goals: goals::Goals,
    /// What runs in the background, as the CLI last listed it.
    tasks: Vec<Task>,
    /// Blocks that streamed, by the API message they belong to, in the order
    /// they started.
    messages: HashMap<String, Vec<StreamedBlock>>,
    /// The main agent's last request: its model, and what it read and wrote.
    request: Option<(String, Usage)>,
    mode: Mode,
}

/// What the CLI last said about its permission mode.
#[derive(Debug, Default)]
struct Mode {
    now: String,
    /// The one that it began to plan in. Empty if it started with a plan.
    before: String,
}

impl Mode {
    fn hear(&mut self, now: Option<String>) {
        let Some(now) = now.filter(|now| *now != self.now) else {
            return;
        };
        let old = std::mem::replace(&mut self.now, now);
        if self.plans() {
            self.before = old;
        }
    }

    fn plans(&self) -> bool {
        self.now == "plan"
    }

    /// Whether agreeing to the plan may also allow edits. The others allow them
    /// already, and it would take the CLI out of them.
    fn may_begin_with_edits(&self) -> bool {
        ["", "default", "acceptEdits"].contains(&self.before.as_str())
    }
}

#[derive(Debug)]
struct StreamedBlock {
    index: u64,
    id: BlockId,
    settled: bool,
}

impl Decoder {
    /// Forgets the wire blocks of the process that ended. Call it when a new
    /// process takes over the session.
    pub fn restart(&mut self) {
        self.messages.clear();
        self.tasks.clear();
        self.request = None;
        self.mode = Mode::default();
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn continuing(session: &Session) -> Self {
        let next_block = session.next_block_number();
        Self {
            next_block,
            goals: goals::Goals::continuing(session),
            ..Self::default()
        }
    }

    pub(crate) fn interrupt(&mut self) {
        self.goals.interrupt();
    }

    pub fn decode(&mut self, incoming: Incoming) -> Vec<Event> {
        let wire = match incoming.0 {
            Parsed::Known(wire) => wire,
            Parsed::Unknown { kind, .. } => return vec![Event::Unrecognized { kind }],
        };
        match self.goals.observe(&wire) {
            Some(goals::Change::Only(event)) => vec![event],
            Some(goals::Change::Also(event)) => {
                let mut events = self.events(wire);
                events.insert(0, event);
                events
            }
            None => self.events(wire),
        }
    }

    fn events(&mut self, wire: Wire) -> Vec<Event> {
        match wire {
            Wire::System(System::Init {
                session_id,
                model,
                cwd,
                permission_mode,
            }) => {
                self.mode.hear(permission_mode);
                vec![Event::TurnStarted {
                    session: SessionId::new(session_id),
                    model,
                    cwd,
                }]
            }
            Wire::System(System::Status { permission_mode }) => {
                self.mode.hear(permission_mode);
                Vec::new()
            }
            Wire::System(System::ApiRetry {
                attempt,
                max_retries,
                error_status,
                error,
            }) => vec![Event::Retrying(Retry {
                reason: match (error.as_str(), error_status) {
                    ("overloaded", _) => "Claude is overloaded.".to_owned(),
                    ("authentication_failed", _) => {
                        format!("Claude did not accept your sign-in. Check it under {ACCOUNTS}.")
                    }
                    (_, Some(status)) => format!("Claude had a problem (error {status})."),
                    (_, None) => "No connection to Claude.".to_owned(),
                },
                attempt: Some((attempt, max_retries)),
            })],
            Wire::System(System::BackgroundTasksChanged { tasks }) => {
                let known = std::mem::take(&mut self.tasks);
                self.tasks = tasks
                    .into_iter()
                    .map(|task| task.with_call(&known))
                    .collect();
                vec![self.background()]
            }
            // The list comes first and doesn't say which call started what.
            Wire::System(System::TaskStarted {
                task_id,
                task_type,
                tool_use_id,
            }) => match self.tasks.iter_mut().find(|t| t.id.as_str() == task_id) {
                Some(task) => {
                    if let Some(kind) = task_type {
                        task.workflow = kind == "local_workflow";
                        task.wait = shell_wait(&kind);
                    }
                    if let Some(call) = tool_use_id {
                        task.call = Some(ToolCallId::new(call));
                    }
                    vec![self.background()]
                }
                None => Vec::new(),
            },
            // The call that started it has a result already, which says that it
            // runs. This one says how it went. A subagent that the main agent waits
            // for isn't listed, and its call gets a result of its own.
            Wire::System(System::TaskNotification {
                task_id,
                tool_use_id: Some(call),
                status,
                summary,
            }) if self.tasks.iter().any(|t| t.id.as_str() == task_id) => {
                vec![Event::ToolFinished {
                    call: ToolCallId::new(call),
                    output: match status.as_str() {
                        "stopped" => "Stopped.".to_owned(),
                        _ => summary,
                    },
                    // The user stopping it is no failure.
                    is_error: status == "failed",
                }]
            }
            Wire::System(System::CompactBoundary { compact_metadata }) => {
                let model = self.request.take().map(|(model, _)| model);
                let filled = model.zip(compact_metadata.post_tokens);
                let filled = filled.map(|(model, used)| Event::ContextUsed {
                    model,
                    used,
                    window: None,
                });
                // The CLI says so to a terminal only, and details can be lost.
                let words = match compact_metadata.trigger.as_deref() {
                    Some("manual") => "*The conversation so far is now a summary.*",
                    _ => "*The context was full, so the conversation so far is now a summary.*",
                };
                let block = BlockId::new(self.next_block);
                self.next_block += 1;
                let note = Event::BlockCompleted {
                    block,
                    content: BlockContent::Text(words.to_owned()),
                    aborted: false,
                };
                filled.into_iter().chain([note]).collect()
            }
            Wire::System(System::Informational {
                prompt_submit_outcome: Some(outcome),
                ..
            }) if outcome.kind == "blocked_by_hook" => {
                let block = BlockId::new(self.next_block);
                self.next_block += 1;
                let reason = outcome.reason.unwrap_or_default();
                // Nothing else says why there is no reply.
                let words = match reason.trim() {
                    "" => "*One of your hooks refused this message.*".to_owned(),
                    reason => format!("*One of your hooks refused this message:* {reason}"),
                };
                vec![Event::BlockCompleted {
                    block,
                    content: BlockContent::Text(words),
                    aborted: false,
                }]
            }
            Wire::System(
                System::Informational { .. }
                | System::Notification { .. }
                | System::ThinkingTokens
                | System::UiInvalidate
                | System::TaskNotification { .. }
                | System::HookStarted
                | System::HookResponse
                | System::TaskProgress
                | System::TaskUpdated,
            ) => Vec::new(),
            // Its whole blocks follow, and those are enough for a subagent.
            Wire::StreamEvent {
                parent_tool_use_id: Some(_),
                ..
            } => Vec::new(),
            Wire::StreamEvent {
                api_message_id,
                event,
                ..
            } => self
                .stream_event(api_message_id, event)
                .into_iter()
                .collect(),
            Wire::Assistant {
                message,
                aborted,
                parent_tool_use_id: Some(parent),
                ..
            } => message
                .content
                .into_iter()
                .map(|content| Event::SubagentBlock {
                    parent: ToolCallId::new(parent.clone()),
                    block: self.settle(&message.id),
                    content: content.into(),
                    aborted,
                })
                .collect(),
            // The result repeats it as the reason that the turn failed.
            Wire::Assistant {
                is_api_error_message: true,
                ..
            } => Vec::new(),
            Wire::Assistant {
                message, aborted, ..
            } => message
                .content
                .into_iter()
                .map(|content| Event::BlockCompleted {
                    block: self.settle(&message.id),
                    content: content.into(),
                    aborted,
                })
                .collect(),
            Wire::User {
                message,
                parent_tool_use_id,
                tool_use_result,
                ..
            } => message
                .content
                .into_iter()
                .filter_map(|block| match block {
                    UserBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => Some(Event::ToolFinished {
                        call: ToolCallId::new(tool_use_id),
                        // The CLI's own words here are instructions for the model.
                        output: match tool_use_result["isAsync"].as_bool() {
                            Some(true) => "It works in the background.".to_owned(),
                            _ => content.into_text(),
                        },
                        is_error,
                    }),
                    // The prompt that the main agent wrote for a subagent, which the
                    // call that started it holds already.
                    UserBlock::Text { .. } if parent_tool_use_id.is_some() => None,
                    UserBlock::Text { text } if INTERRUPTION_NOTES.contains(&text.as_str()) => None,
                    UserBlock::Text { .. } => Some(Event::Unrecognized {
                        kind: "user/text".to_owned(),
                    }),
                })
                .collect(),
            Wire::ControlRequest {
                request_id,
                request:
                    ControlRequest::CanUseTool {
                        tool_name,
                        input,
                        tool_use_id,
                        description,
                        permission_suggestions,
                        blocked_path,
                        decision_reason,
                    },
            } => {
                let stopped_at_path = blocked_path.is_some();
                let why = Why {
                    // What it says of every command it has to ask about.
                    reason: decision_reason
                        .as_str()
                        .filter(|reason| *reason != "This command requires approval")
                        .map(str::to_owned),
                    path: blocked_path,
                };
                let mode = &self.mode;
                let grants = offered(&tool_name, &permission_suggestions, stopped_at_path, mode);
                vec![Event::RequestOpened {
                    request: RequestId::new(request_id),
                    call: ToolCallId::new(tool_use_id),
                    ask: ask(tool_name, input, description, grants, Box::new(why)),
                }]
            }
            Wire::ControlCancelRequest { request_id } => vec![Event::RequestWithdrawn {
                request: RequestId::new(request_id),
            }],
            // See `Incoming::limits`, which reads the second.
            Wire::ControlResponse { .. }
            | Wire::RateLimitEvent { .. }
            | Wire::PromptSuggestion { .. } => Vec::new(),
            Wire::Result(result) => {
                // The session is gone, or the place in it that a new one goes on from.
                let lost = matches!(
                    result.startup_failure_reason.as_deref(),
                    Some("resume_target_not_found" | "resume_message_not_found")
                );
                let own = result
                    .origin
                    .as_ref()
                    .is_some_and(|o| o.kind == "task-notification");
                // Only now does it say how much the model can hold.
                let filled = self.request.as_ref().and_then(|(model, usage)| {
                    let window = result.window(model)?;
                    Some(usage.context(model, Some(window)))
                });
                let finished = Event::TurnFinished {
                    outcome: result.outcome(),
                };
                lost.then_some(Event::ResumeFailed)
                    .into_iter()
                    .chain(filled)
                    .chain(own.then_some(Event::TurnUnprompted))
                    .chain([finished])
                    .collect()
            }
        }
    }

    fn background(&self) -> Event {
        Event::Background {
            tasks: self.tasks.clone(),
        }
    }

    fn stream_event(&mut self, message: String, event: StreamEvent) -> Option<Event> {
        match event {
            StreamEvent::ContentBlockStart {
                index,
                content_block,
            } => Some(Event::BlockStarted {
                block: self.block_at(message, index),
                kind: match content_block {
                    StartBlock::Text => BlockKind::Text,
                    StartBlock::Thinking => BlockKind::Thinking,
                    StartBlock::ToolUse { id, name } => BlockKind::ToolCall {
                        call: ToolCallId::new(id),
                        name,
                    },
                },
            }),
            StreamEvent::ContentBlockDelta { index, delta } => {
                let text = match delta {
                    Delta::Text { text }
                    | Delta::Thinking { thinking: text }
                    | Delta::InputJson { partial_json: text } => text,
                    Delta::Signature => return None,
                };
                Some(Event::BlockDelta {
                    block: self.block_at(message, index),
                    text,
                })
            }
            StreamEvent::MessageStart { message } => {
                let known = !message.model.is_empty();
                self.request = known.then_some((message.model, message.usage));
                None
            }
            // It comes once, as the request ends, and repeats some of the counts.
            StreamEvent::MessageDelta { usage } => {
                let (model, so_far) = self.request.as_mut()?;
                so_far.update(usage);
                Some(so_far.context(model, None))
            }
            StreamEvent::MessageStop | StreamEvent::ContentBlockStop => None,
        }
    }

    fn block_at(&mut self, message: String, index: u64) -> BlockId {
        let blocks = self.messages.entry(message).or_default();
        if let Some(block) = blocks.iter().find(|b| b.index == index) {
            return block.id;
        }
        let id = BlockId::new(self.next_block);
        self.next_block += 1;
        blocks.push(StreamedBlock {
            index,
            id,
            settled: false,
        });
        id
    }

    /// The block an `assistant` snapshot settles. A snapshot names its message
    /// but not the block's index, so it belongs to the message's first block
    /// that started and is not settled, or else to a new block.
    fn settle(&mut self, message: &str) -> BlockId {
        let open = self
            .messages
            .get_mut(message)
            .and_then(|blocks| blocks.iter_mut().find(|b| !b.settled));
        if let Some(block) = open {
            block.settled = true;
            return block.id;
        }
        let id = BlockId::new(self.next_block);
        self.next_block += 1;
        id
    }
}

/// The fields of a tool's input that name its file.
pub(crate) const FILES: [&str; 2] = ["file_path", "notebook_path"];
/// The text an edit takes out, and the text it puts there.
pub(crate) const EDIT: [&str; 2] = ["old_string", "new_string"];
/// The fields that best say what a call without a file or a command did.
pub(crate) const SUMMARY: [&str; 5] = ["pattern", "url", "query", "description", "prompt"];

/// The tool that asks the user something.
pub(crate) const QUESTION: &str = "AskUserQuestion";

/// The tool that shows the user a plan and asks to begin.
pub(crate) const PLAN: &str = "ExitPlanMode";

/// The plan in the input of [`PLAN`]. The CLI also names the file it keeps it in,
/// in a folder of its own.
pub(crate) fn plan(input: &Value) -> Option<&str> {
    let [plan, file] = PLAN_FIELDS;
    input[plan].as_str().filter(|_| input[file].is_string())
}

pub(crate) const PLAN_FIELDS: [&str; 2] = ["plan", "planFilePath"];

/// A completed call's input as the model wrote it. The CLI adds the plan to
/// [`PLAN`] once the call has streamed.
pub(crate) fn as_streamed(tool: &str, input: &Value) -> Value {
    let mut input = input.clone();
    if let Some(fields) = input.as_object_mut().filter(|_| tool == PLAN) {
        fields.retain(|name, _| !PLAN_FIELDS.contains(&name.as_str()));
    }
    input
}

/// The questions in the input of [`QUESTION`].
pub(crate) fn questions(input: &Value) -> Option<Vec<Question>> {
    input.get("questions")?;
    let parsed = QuestionsInput::deserialize(input).ok()?;
    Some(parsed.questions.into_iter().map(Into::into).collect())
}

/// What the user chose for each question of an answer that
/// [`answer_questions`] made.
pub(crate) fn answers(input: &Value) -> Option<Vec<String>> {
    let answers = input.get("answers")?;
    let chosen = questions(input)?.into_iter();
    let chosen = chosen.map(|q| answers[&q.text].as_str().unwrap_or_default().to_owned());
    Some(chosen.collect())
}

/// The files that a call's input names.
pub(crate) fn files(input: &Value) -> impl Iterator<Item = &str> {
    FILES.into_iter().filter_map(|name| input[name].as_str())
}

const INTERRUPTION_NOTES: [&str; 2] = [
    "[Request interrupted by user]",
    "[Request interrupted by user for tool use]",
];

/// What the CLI's `permission_suggestions` would grant. A suggestion with a
/// kind, value or field not listed here is left out whole, so nothing is sent
/// back that the user wasn't shown.
fn suggested(suggestion: &Value) -> Option<Vec<Grant>> {
    let fields = suggestion.as_object()?;
    let only = |known: &[&str]| {
        let mut others = fields
            .keys()
            .filter(|k| *k != "type" && *k != "destination");
        others.all(|k| known.contains(&k.as_str()))
    };
    let text = |value: &Value| value.as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    let grants: Vec<Grant> = match fields.get("type")?.as_str()? {
        "addRules" if only(&["rules", "behavior"]) && suggestion["behavior"] == "allow" => {
            let rules = suggestion["rules"].as_array()?.iter().map(|rule| {
                let fields = rule.as_object()?;
                let known = fields.keys().all(|k| k == "toolName" || k == "ruleContent");
                let tool = text(&rule["toolName"]).filter(|_| known)?;
                let rule = match fields.get("ruleContent") {
                    Some(content) => Some(text(content)?),
                    None => None,
                };
                Some(Grant::Tool { tool, rule })
            });
            rules.collect::<Option<_>>()?
        }
        "addDirectories" if only(&["directories"]) => {
            let folders = suggestion["directories"].as_array()?.iter();
            let folders = folders.map(|folder| Some(Grant::Folder(text(folder)?)));
            folders.collect::<Option<_>>()?
        }
        "setMode" if only(&["mode"]) && suggestion["mode"] == "acceptEdits" => vec![Grant::Edits],
        _ => return None,
    };
    Some(grants)
}

/// What to offer for a request. A `Bash` command is stopped at a path when it
/// writes or reads outside what the session may. A rule for the command allows
/// the command and not the path, so without something that covers the path the
/// same command would be asked again.
fn offered(tool: &str, suggestions: &[Value], stopped_at_path: bool, mode: &Mode) -> Vec<Grant> {
    // The CLI suggests nothing for a plan, and takes the mode it goes on in.
    if tool == PLAN {
        let edits = mode.may_begin_with_edits().then_some(Grant::Edits);
        return edits.into_iter().collect();
    }
    let mut grants: Vec<Grant> = suggestions.iter().filter_map(suggested).flatten().collect();
    // To allow edits ends the planning, and the user has seen no plan yet.
    grants.retain(|grant| !(mode.plans() && matches!(grant, Grant::Edits)));
    let covers_path = grants.iter().any(|grant| match grant {
        Grant::Edits => true,
        Grant::Tool { tool, .. } => ["Read", "Edit", "Write"].contains(&tool.as_str()),
        _ => false,
    });
    if tool == "Bash" && stopped_at_path && !covers_path {
        return Vec::new();
    }
    grants
}

/// The grants as the CLI's permission updates, for this session and no longer.
fn permission_updates(grants: &[Grant]) -> Vec<Value> {
    let mut updates = Vec::<Value>::new();
    for grant in grants {
        let (kind, list, item) = match grant {
            Grant::Tool { tool, rule } => {
                let mut item = json!({ "toolName": tool });
                if let Some(rule) = rule {
                    item["ruleContent"] = json!(rule);
                }
                ("addRules", "rules", item)
            }
            Grant::Folder(folder) => ("addDirectories", "directories", json!(folder)),
            Grant::Edits => {
                updates.push(json!({
                    "type": "setMode", "mode": "acceptEdits", "destination": "session"
                }));
                continue;
            }
            // Codex's own, which Claude Code never offers.
            Grant::Files(_) | Grant::Command { .. } | Grant::Host { .. } => continue,
        };
        match updates.last_mut() {
            Some(update) if update["type"] == kind => {
                let items = update[list].as_array_mut().expect("written below");
                items.push(item);
            }
            _ => {
                let mut update = json!({ "type": kind, "destination": "session" });
                update[list] = json!([item]);
                if kind == "addRules" {
                    update["behavior"] = json!("allow");
                }
                updates.push(update);
            }
        }
    }
    updates
}

fn ask(
    tool: String,
    input: Value,
    description: Option<String>,
    grants: Vec<Grant>,
    why: Box<Why>,
) -> Ask {
    if tool == QUESTION
        && let Some(questions) = questions(&input)
    {
        return Ask::Question { questions, input };
    }
    Ask::Permission {
        tool,
        input,
        description,
        grants,
        why,
    }
}

/// Encodes `command` as the line the host writes to stdin, without the
/// newline. `interrupt_id` names an interrupt, and is unused for other
/// commands. Give each interrupt that is still open a different one.
/// `pictures` are what a prompt shows.
pub fn encode(command: &Command, pictures: Vec<Image>, interrupt_id: &str) -> String {
    let line = match command {
        // The runtime rejects a native steer before it can reach this encoder.
        Command::Steer { .. } => return String::new(),
        Command::Prompt(text) => HostWire::User {
            message: Prompt {
                role: Role::User,
                content: match pictures.is_empty() {
                    true => PromptContent::Text(text.clone()),
                    // The model does better with the pictures first.
                    false => {
                        let shown = pictures
                            .into_iter()
                            .map(|source| HostBlock::Image { source });
                        // The API refuses a block of text with nothing in it.
                        let said = (!text.trim().is_empty())
                            .then(|| HostBlock::Text { text: text.clone() });
                        PromptContent::Blocks(shown.chain(said).collect())
                    }
                },
            },
        },
        Command::Answer { request, decision } => HostWire::ControlResponse {
            response: Reply::Success {
                request_id: request.as_str().to_owned(),
                response: match decision {
                    Decision::Allow { input } => Behavior::Allow {
                        updated_input: input.clone(),
                        updated_permissions: None,
                    },
                    Decision::AllowForSession { input, grants } => Behavior::Allow {
                        updated_input: input.clone(),
                        updated_permissions: Some(permission_updates(grants)),
                    },
                    Decision::Deny { message } => Behavior::Deny {
                        message: message.clone(),
                    },
                },
            },
        },
        Command::Interrupt => HostWire::ControlRequest {
            request_id: interrupt_id.to_owned(),
            request: HostRequest::Interrupt,
        },
    };
    serde_json::to_string(&line).expect("host lines hold only strings and JSON values")
}

/// Names the one [`instruct`] of a process.
const INSTRUCT: &str = "globe-instructions";

/// The line that gives the agent a project's instructions, before its first prompt.
/// It goes over stdin, because every user of the computer can read a command line.
pub(crate) fn instruct(text: Option<String>, prompt_suggestions: bool) -> String {
    let line = HostWire::ControlRequest {
        // A CLI can refuse optional predictions without refusing any project instructions.
        request_id: if text.is_some() {
            INSTRUCT
        } else {
            "globe-predictions"
        }
        .to_owned(),
        request: HostRequest::Initialize {
            append_system_prompt: text,
            prompt_suggestions,
        },
    };
    serde_json::to_string(&line).expect("host lines hold only strings and JSON values")
}

/// The line that ends one background task. An interrupt ends subagents too, but
/// it leaves commands running.
pub(crate) fn stop_task(task: &TaskId, request_id: String) -> String {
    let line = HostWire::ControlRequest {
        request_id,
        request: HostRequest::StopTask {
            task_id: task.as_str().to_owned(),
        },
    };
    serde_json::to_string(&line).expect("host lines hold only strings and JSON values")
}

/// The decision that answers a question request. `input` is the request's
/// own input, and `chosen` pairs each question's text with the label of the
/// option picked.
pub fn answer_questions(input: &Value, chosen: &[(&str, &str)]) -> Decision {
    let mut input = input.clone();
    let answers: serde_json::Map<String, Value> = chosen
        .iter()
        .map(|(question, label)| ((*question).to_owned(), Value::from(*label)))
        .collect();
    if let Some(fields) = input.as_object_mut() {
        fields.insert("answers".to_owned(), Value::Object(answers));
    }
    Decision::Allow { input }
}

/// A line the host wrote to stdin, read back.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostLine {
    pub command: Command,
    pub pictures: Vec<Image>,
    /// The interrupt's id, to give [`encode`] when writing the line again.
    pub interrupt_id: Option<String>,
}

/// Reads back a line [`encode`] could have written. `None` for anything else.
#[cfg(feature = "test-support")]
pub fn parse_host_line(line: &str) -> Option<HostLine> {
    let mut pictures = Vec::new();
    let (command, interrupt_id) = match serde_json::from_str(line).ok()? {
        HostWire::User { message } => {
            let mut said = String::new();
            match message.content {
                PromptContent::Text(text) => said = text,
                PromptContent::Blocks(blocks) => {
                    for block in blocks {
                        match block {
                            HostBlock::Image { source } => pictures.push(source),
                            HostBlock::Text { text } => said.push_str(&text),
                        }
                    }
                }
            }
            (Command::Prompt(said), None)
        }
        HostWire::ControlResponse {
            response:
                Reply::Success {
                    request_id,
                    response,
                },
        } => (
            Command::Answer {
                request: RequestId::new(request_id),
                decision: match response {
                    Behavior::Allow {
                        updated_input: input,
                        updated_permissions: None,
                    } => Decision::Allow { input },
                    Behavior::Allow {
                        updated_input: input,
                        updated_permissions: Some(updates),
                    } => {
                        if updates.iter().any(|u| u["destination"] != "session") {
                            return None;
                        }
                        let grants = updates.iter().map(suggested).collect::<Option<Vec<_>>>()?;
                        let grants = grants.concat();
                        Decision::AllowForSession { input, grants }
                    }
                    Behavior::Deny { message } => Decision::Deny { message },
                },
            },
            None,
        ),
        HostWire::ControlRequest {
            request_id,
            request: HostRequest::Interrupt,
        } => (Command::Interrupt, Some(request_id)),
        HostWire::ControlRequest { .. }
        | HostWire::ControlResponse {
            response: Reply::Error { .. },
        } => return None,
    };
    Some(HostLine {
        command,
        pictures,
        interrupt_id,
    })
}

/// One model Claude Code offers the signed-in account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedModel {
    /// What `--model` takes. It can be an alias such as `opus`.
    pub value: String,
    /// The model `value` runs today, as a turn reports it.
    pub resolved: String,
    pub name: String,
    pub efforts: Vec<String>,
    /// Claude Code keeps older versions out of its short list.
    pub older: bool,
}

/// Something that a message can start with, after a `/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// What to write after it, as in "[<target>]".
    #[serde(default, rename = "argumentHint")]
    pub hint: String,
    /// It comes with Claude Code.
    #[serde(default)]
    pub builtin: bool,
}

/// The only command of Claude Code itself that Globe offers. Most others change
/// what Globe has a place for, such as the model, or belong to a terminal.
const SHORTEN: &str = "compact";

/// Whether a prompt only asks for a summary of the conversation.
pub fn shortens(prompt: &str) -> bool {
    let command = prompt.trim_start().strip_prefix('/');
    command.and_then(|text| text.split_whitespace().next()) == Some(SHORTEN)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelList {
    /// The user's own skills and commands, if the process was started with them.
    pub commands: Vec<ListedCommand>,
    pub models: Vec<ListedModel>,
    /// The model a session runs when it starts without `--model`.
    pub configured: Option<String>,
    /// The effort that session runs without `--effort`.
    pub configured_effort: Option<String>,
}

/// Asks a process that has not been sent a prompt which models it offers.
///
/// The answers also describe the account and its settings. Only the fields of
/// [`ModelList`] are read from them.
pub fn list_models(mut stdin: impl Write, mut stdout: impl BufRead) -> io::Result<ModelList> {
    let offered = query(
        &mut stdin,
        &mut stdout,
        "models",
        HostRequest::Initialize {
            append_system_prompt: None,
            prompt_suggestions: false,
        },
    )?;
    let mut commands = offered.commands;
    commands.retain(|command| {
        let plain = |c: char| !c.is_whitespace() && !c.is_control();
        let named = !command.name.is_empty() && command.name.chars().all(plain);
        named && (!command.builtin || command.name == SHORTEN)
    });
    let settings = query(
        &mut stdin,
        &mut stdout,
        "settings",
        HostRequest::GetSettings,
    )?;
    let applied = settings.applied.unwrap_or_default();

    let mut models: Vec<ListedModel> = offered
        .models
        .into_iter()
        .filter_map(|model| serde_json::from_value::<OfferedModel>(model).ok())
        .map(|model| ListedModel {
            resolved: model.resolved_model.unwrap_or_else(|| model.value.clone()),
            name: versioned(
                model.display_name.unwrap_or_else(|| model.value.clone()),
                &model.description,
            ),
            value: model.value,
            efforts: model.supported_effort_levels,
            older: model.overflow,
        })
        .collect();
    // This row repeats another one under the name "Default".
    let recommended = models
        .iter()
        .position(|model| model.value == "default")
        .map(|i| models.remove(i).resolved);
    if models.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(ModelList {
        commands,
        models,
        configured: applied.model.or(recommended),
        configured_effort: applied.effort,
    })
}

/// Reads the effort a session of `model` runs without `--effort`.
///
/// Moves the process to that model, so use it only on one that lists models.
/// `None` means the model has no effort setting or the process refused it.
pub fn model_effort(
    mut stdin: impl Write,
    mut stdout: impl BufRead,
    model: &str,
) -> io::Result<Option<String>> {
    let set = HostRequest::SetModel {
        model: model.to_owned(),
    };
    if query(&mut stdin, &mut stdout, "model", set)?.refused {
        return Ok(None);
    }
    let settings = query(&mut stdin, &mut stdout, "effort", HostRequest::GetSettings)?;
    Ok(settings.applied.and_then(|applied| applied.effort))
}

/// Asks how much of the user's plan is used, which costs nothing. There are no
/// limits without a plan, and no answer from a CLI that couldn't find out.
pub fn plan_limits(mut stdin: impl Write, mut stdout: impl BufRead) -> io::Result<Option<Limits>> {
    // Otherwise it first reads every transcript on the computer, for minutes.
    let usage = HostRequest::GetUsage {
        skip_behaviors: true,
    };
    let answer = query(&mut stdin, &mut stdout, "usage", usage)?;
    if answer.rate_limits_available == Some(false) {
        return Ok(Some(Limits::default()));
    }
    let listed = answer.rate_limits["limits"].as_array();
    let limits = |listed: &Vec<Value>| Limits(listed.iter().filter_map(plan_limit).collect());
    Ok(listed.map(limits))
}

/// One limit, under the key that a line during a turn has for it.
fn plan_limit(limit: &Value) -> Option<Limit> {
    let precise = limit["percent_precise"].as_f64();
    let used = precise.or(limit["percent"].as_f64())?;
    let resets = limit["resets_at"].as_str();
    let resets = resets.and_then(|at| at.parse::<jiff::Timestamp>().ok());
    let resets = resets.map(|at| at.as_second());
    match limit["kind"].as_str()? {
        "session" => named_limit("five_hour", used, resets),
        "weekly_all" => named_limit("seven_day", used, resets),
        "weekly_scoped" => {
            let model = limit["scope"]["model"]["display_name"].as_str()?;
            let key = format!("seven_day_{}", model.to_lowercase());
            Some(Limit::new(&key, WEEKLY.into(), used, resets).of_model(model))
        }
        // One that this build doesn't know still counts.
        kind => Some(Limit::new(kind, OTHER.into(), used, resets)),
    }
}

/// Sends one request and waits for its answer. Skips anything else.
fn query(
    stdin: &mut impl Write,
    stdout: &mut impl BufRead,
    id: &str,
    request: HostRequest,
) -> io::Result<AnswerFields> {
    const LONGEST_LINE: u64 = 8 * 1024 * 1024;
    let line = HostWire::ControlRequest {
        request_id: id.to_owned(),
        request,
    };
    serde_json::to_writer(&mut *stdin, &line)?;
    stdin.write_all(b"\n")?;
    stdin.flush()?;
    loop {
        let mut line = String::new();
        stdout.by_ref().take(LONGEST_LINE).read_line(&mut line)?;
        if !line.ends_with('\n') {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Ok(Answer { response }) = serde_json::from_str::<Answer>(&line)
            && response.request_id == id
        {
            return Ok(AnswerFields {
                refused: response.subtype.as_deref() == Some("error"),
                ..response.response.unwrap_or_default()
            });
        }
    }
}

/// A signed-out CLI lists "Opus" and gives the version only at the start of
/// the description, as in "Opus 5.6 · For complex work".
fn versioned(name: String, description: &str) -> String {
    let numbered = |text: &str| text.contains(|c: char| c.is_ascii_digit());
    let lead = description.split(" · ").next().unwrap_or_default();
    let version = lead.strip_prefix(&name).is_some_and(|rest| {
        rest.strip_prefix(' ')
            .is_some_and(|rest| numbered(rest) && !rest.contains(' '))
    });
    if version && !numbered(&name) {
        lead.to_owned()
    } else {
        name
    }
}

#[derive(Deserialize)]
struct Answer {
    response: AnswerTo,
}

#[derive(Deserialize)]
struct AnswerTo {
    request_id: String,
    subtype: Option<String>,
    response: Option<AnswerFields>,
}

#[derive(Default, Deserialize)]
struct AnswerFields {
    #[serde(default)]
    models: Vec<Value>,
    #[serde(default, deserialize_with = "counted")]
    commands: Vec<ListedCommand>,
    applied: Option<Applied>,
    #[serde(default)]
    rate_limits: Value,
    rate_limits_available: Option<bool>,
    #[serde(skip)]
    refused: bool,
}

#[derive(Default, Deserialize)]
struct Applied {
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfferedModel {
    value: String,
    resolved_model: Option<String>,
    display_name: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    supported_effort_levels: Vec<String>,
    #[serde(default)]
    overflow: bool,
}

// What the CLI writes.

/// Reads what only counts something. In a shape that Globe doesn't know it counts
/// nothing, and the line still says the rest, such as that the turn is over.
fn counted<'de, T, D>(data: D) -> Result<T, D::Error>
where
    T: Default + serde::de::DeserializeOwned,
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(data)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Wire {
    System(System),
    PromptSuggestion {
        session_id: String,
        suggestion: String,
        parent_tool_use_id: Option<String>,
    },
    StreamEvent {
        api_message_id: String,
        event: StreamEvent,
        parent_tool_use_id: Option<String>,
    },
    Assistant {
        #[serde(default)]
        uuid: Option<String>,
        message: AssistantMessage,
        #[serde(default)]
        aborted: bool,
        /// Claude Code wrote this in place of the model.
        #[serde(default)]
        is_api_error_message: bool,
        /// The call that started the subagent whose line this is.
        parent_tool_use_id: Option<String>,
    },
    User {
        message: UserMessage,
        parent_tool_use_id: Option<String>,
        #[serde(default, rename = "isSynthetic")]
        is_synthetic: bool,
        #[serde(default)]
        tool_use_result: Value,
    },
    ControlRequest {
        request_id: String,
        request: ControlRequest,
    },
    ControlCancelRequest {
        request_id: String,
    },
    ControlResponse {
        response: Answered,
    },
    RateLimitEvent {
        #[serde(default, deserialize_with = "counted")]
        rate_limit_info: RateLimit,
    },
    Result(TurnResult),
}

#[derive(Debug, Deserialize)]
struct Answered {
    request_id: String,
    subtype: Option<String>,
}

/// What became of a prompt before the model had it.
#[derive(Debug, Deserialize)]
struct Submitted {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
enum System {
    Init {
        session_id: String,
        model: String,
        cwd: String,
        #[serde(default, rename = "permissionMode")]
        permission_mode: Option<String>,
    },
    Status {
        #[serde(default, rename = "permissionMode")]
        permission_mode: Option<String>,
    },
    /// Words for the user of a terminal.
    Informational {
        content: Option<String>,
        #[serde(default)]
        prompt_submit_outcome: Option<Submitted>,
    },
    Notification {
        key: String,
    },
    ThinkingTokens,
    UiInvalidate,
    ApiRetry {
        attempt: u32,
        max_retries: u32,
        /// Missing when no answer came at all.
        error_status: Option<u16>,
        error: String,
    },
    BackgroundTasksChanged {
        tasks: Vec<ListedTask>,
    },
    TaskStarted {
        task_id: String,
        task_type: Option<String>,
        tool_use_id: Option<String>,
    },
    /// The user's own hooks, which only run if the user lets them.
    HookStarted,
    HookResponse,
    TaskProgress,
    TaskUpdated,
    /// A summary took the place of what was said before.
    CompactBoundary {
        #[serde(default, deserialize_with = "counted")]
        compact_metadata: Compacted,
    },
    TaskNotification {
        task_id: String,
        tool_use_id: Option<String>,
        status: String,
        #[serde(default)]
        summary: String,
    },
}

#[derive(Debug, Default, Deserialize)]
struct Compacted {
    trigger: Option<String>,
    post_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ListedTask {
    task_id: String,
    task_type: Option<String>,
    #[serde(default)]
    description: String,
}

fn shell_wait(kind: &str) -> TaskWait {
    match kind {
        "local_bash" | "local_monitor" => TaskWait::Detached,
        _ => TaskWait::Unavailable,
    }
}

impl ListedTask {
    /// Keeps what an earlier list has learned about the task.
    fn with_call(self, known: &[Task]) -> Task {
        let known = known.iter().find(|task| task.id.as_str() == self.task_id);
        Task {
            wait: self.task_type.as_deref().map_or_else(
                || known.map_or(TaskWait::Unavailable, |task| task.wait),
                shell_wait,
            ),
            workflow: self.task_type.as_deref().map_or_else(
                || known.is_some_and(|task| task.workflow),
                |kind| kind == "local_workflow",
            ),
            call: known.and_then(|task| task.call.clone()),
            id: TaskId::new(self.task_id),
            description: self.description,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StreamEvent {
    MessageStart {
        #[serde(default, deserialize_with = "counted")]
        message: StartedMessage,
    },
    MessageDelta {
        #[serde(default, deserialize_with = "counted")]
        usage: Usage,
    },
    MessageStop,
    ContentBlockStart {
        index: u64,
        content_block: StartBlock,
    },
    ContentBlockDelta {
        index: u64,
        delta: Delta,
    },
    ContentBlockStop,
}

#[derive(Debug, Default, Deserialize)]
struct StartedMessage {
    #[serde(default)]
    model: String,
    #[serde(default)]
    usage: Usage,
}

/// The tokens of one request. A count is missing where it says nothing new.
#[derive(Debug, Default, Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Usage {
    fn counts(&mut self) -> [&mut Option<u64>; 4] {
        [
            &mut self.input_tokens,
            &mut self.cache_creation_input_tokens,
            &mut self.cache_read_input_tokens,
            &mut self.output_tokens,
        ]
    }

    fn update(&mut self, mut newer: Self) {
        for (count, newer) in self.counts().into_iter().zip(newer.counts()) {
            *count = newer.or(*count);
        }
    }

    /// The next request holds all that this one read, and its answer.
    fn context(&self, model: &str, window: Option<u64>) -> Event {
        let counts = [
            self.input_tokens,
            self.cache_creation_input_tokens,
            self.cache_read_input_tokens,
            self.output_tokens,
        ];
        let counts = counts.into_iter().flatten();
        Event::ContextUsed {
            model: model.to_owned(),
            used: counts.fold(0, u64::saturating_add),
            window,
        }
    }
}

/// How much of the plan is used, in a line that comes during a turn.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimit {
    status: Option<String>,
    rate_limit_type: Option<String>,
    resets_at: Option<i64>,
    #[serde(default)]
    unified_windows: BTreeMap<String, Window>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    /// Of one.
    utilization: Option<f64>,
    resets_at: Option<i64>,
}

const WEEKLY: &str = "Weekly limit";
const OTHER: &str = "Another limit";

/// A limit by the key that Claude has for it, if this build knows it.
fn named_limit(key: &str, used: f64, resets: Option<i64>) -> Option<Limit> {
    let weekly = || Limit::new(key, WEEKLY.into(), used, resets);
    Some(match key {
        "five_hour" => Limit::new(key, FIVE_HOURS.into(), used, resets),
        "seven_day" => weekly(),
        "seven_day_opus" => weekly().of_model("Opus"),
        "seven_day_sonnet" => weekly().of_model("Sonnet"),
        _ => return None,
    })
}

impl RateLimit {
    fn limits(&self) -> Option<Limits> {
        let windows = self.unified_windows.iter();
        let mut limits = Limits(
            windows
                .filter_map(|(key, window)| {
                    named_limit(key, window.utilization? * 100., window.resets_at)
                })
                .collect(),
        );
        // What stopped the turn counts as used up, whatever its share says.
        if self.status.as_deref() == Some("rejected")
            && let Some(key) = &self.rate_limit_type
        {
            let other = || Limit::new(key, OTHER.into(), 100., self.resets_at);
            let reached = named_limit(key, 100., self.resets_at).unwrap_or_else(other);
            limits.merge(Limits(vec![reached]));
        }
        (!limits.0.is_empty()).then_some(limits)
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StartBlock {
    Text,
    Thinking,
    ToolUse { id: String, name: String },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Delta {
    #[serde(rename = "text_delta")]
    Text { text: String },
    #[serde(rename = "thinking_delta")]
    Thinking { thinking: String },
    #[serde(rename = "input_json_delta")]
    InputJson { partial_json: String },
    #[serde(rename = "signature_delta")]
    Signature,
}

#[derive(Debug, Deserialize)]
struct AssistantMessage {
    id: String,
    model: Option<String>,
    content: Vec<ContentBlock>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ContentBlock {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
}

impl From<ContentBlock> for BlockContent {
    fn from(block: ContentBlock) -> Self {
        match block {
            ContentBlock::Text { text } => BlockContent::Text(text),
            ContentBlock::Thinking { thinking } => BlockContent::Thinking(thinking),
            ContentBlock::ToolUse { id, name, input } => BlockContent::ToolCall {
                call: ToolCallId::new(id),
                name,
                input,
            },
        }
    }
}

#[derive(Debug, Deserialize)]
struct UserMessage {
    /// A plain text is the CLI's own: a summary, or what a command printed.
    #[serde(deserialize_with = "blocks")]
    content: Vec<UserBlock>,
}

fn blocks<'de, D: serde::Deserializer<'de>>(data: D) -> Result<Vec<UserBlock>, D::Error> {
    match Value::deserialize(data)? {
        Value::String(text) if text.starts_with("Stop hook feedback:\n") => {
            Ok(vec![UserBlock::Text { text }])
        }
        Value::String(_) => Ok(Vec::new()),
        list => serde_json::from_value(list).map_err(serde::de::Error::custom),
    }
}

/// A tool result's content: plain text, or a list of parts such as text and
/// images.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ToolOutput {
    Text(String),
    Parts(Vec<Value>),
}

impl ToolOutput {
    /// The text a transcript shows. A part that is not text is named in
    /// brackets, so the reader can tell something was there.
    fn into_text(self) -> String {
        match self {
            ToolOutput::Text(text) => text,
            ToolOutput::Parts(parts) => parts
                .iter()
                .map(
                    |part| match (part["type"].as_str(), part["text"].as_str()) {
                        (Some("text"), Some(text)) => text.to_owned(),
                        (kind, _) => format!("[{}]", kind.unwrap_or("unknown")),
                    },
                )
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum UserBlock {
    ToolResult {
        tool_use_id: String,
        content: ToolOutput,
        #[serde(default)]
        is_error: bool,
    },
    Text {
        text: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
enum ControlRequest {
    CanUseTool {
        tool_name: String,
        input: Value,
        tool_use_id: String,
        description: Option<String>,
        #[serde(default)]
        permission_suggestions: Vec<Value>,
        /// Present when a path, not only the tool, is what needs approval.
        blocked_path: Option<String>,
        /// Why the CLI asks, in words.
        #[serde(default)]
        decision_reason: Box<Value>,
    },
}

#[derive(Debug, Deserialize)]
struct QuestionsInput {
    questions: Vec<WireQuestion>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireQuestion {
    question: String,
    header: Option<String>,
    #[serde(default)]
    options: Vec<WireChoice>,
    #[serde(default)]
    multi_select: bool,
    allow_custom_answer: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct WireChoice {
    label: String,
    description: Option<String>,
}

impl From<WireQuestion> for Question {
    fn from(q: WireQuestion) -> Self {
        Question {
            text: q.question,
            header: q.header,
            options: q
                .options
                .into_iter()
                .map(|c| Choice {
                    label: c.label,
                    description: c.description,
                })
                .collect(),
            multi_select: q.multi_select,
            // Claude offers a written answer unless the question rules it out.
            allow_custom_answer: q.allow_custom_answer != Some(false),
        }
    }
}

#[derive(Debug, Deserialize)]
struct TurnResult {
    #[serde(default)]
    is_error: bool,
    terminal_reason: Option<String>,
    errors: Option<Vec<String>>,
    /// The reply, or why there is none.
    result: Option<String>,
    api_error: Option<String>,
    api_error_type: Option<String>,
    startup_failure_reason: Option<String>,
    /// What started the turn, if it was no prompt of the host.
    origin: Option<Origin>,
    /// By model. The other counts in this line also hold the turns before, those
    /// of an earlier process included.
    #[serde(default, deserialize_with = "counted")]
    model_usage_since_last_result: BTreeMap<String, ModelUsage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    context_window: Option<u64>,
    /// The model as a reply names it. The other name can hold a variant.
    canonical_model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Origin {
    kind: String,
}

impl TurnResult {
    /// The most that a request to this model can hold.
    fn window(&self, model: &str) -> Option<u64> {
        let mut models = self.model_usage_since_last_result.iter();
        let same = |name: &str, used: &ModelUsage| {
            name == model || used.canonical_model.as_deref() == Some(model)
        };
        models.find_map(|(name, used)| used.context_window.filter(|_| same(name, used)))
    }

    fn outcome(self) -> Outcome {
        match self.terminal_reason.as_deref() {
            Some("aborted_streaming" | "aborted_tools") => Outcome::Interrupted,
            _ if self.is_error => Outcome::Failed {
                errors: self.reasons(),
            },
            _ => Outcome::Completed,
        }
    }

    fn reasons(self) -> Vec<String> {
        if self.api_error.as_deref() == Some("no_credential") {
            return vec![format!(
                "Claude Code is signed out. Sign in under {ACCOUNTS}, then send your message again."
            )];
        }
        let mut reasons = self.errors.unwrap_or_default();
        if reasons.is_empty() {
            reasons.extend(self.result.filter(|text| !text.trim().is_empty()));
        }
        if self.api_error_type.as_deref() == Some("authentication_error") {
            reasons.push(format!("Check your sign-in under {ACCOUNTS}."));
        }
        reasons
    }
}

// What the host writes.

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum HostWire {
    User {
        message: Prompt,
    },
    ControlResponse {
        response: Reply,
    },
    ControlRequest {
        request_id: String,
        request: HostRequest,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct Prompt {
    role: Role,
    content: PromptContent,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum PromptContent {
    Text(String),
    Blocks(Vec<HostBlock>),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum HostBlock {
    Image { source: Image },
    Text { text: String },
}

/// A picture inside a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Image {
    Base64 { media_type: String, data: String },
}

impl Image {
    /// Reads the file of a picture. It is a PNG, or a JPEG by its name.
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        let jpeg = path.extension().is_some_and(|kind| kind == "jpg");
        Ok(Self::Base64 {
            media_type: if jpeg { "image/jpeg" } else { "image/png" }.to_owned(),
            data: base64(&std::fs::read(path)?),
        })
    }
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let byte = |i: usize| u32::from(three.get(i).copied().unwrap_or_default());
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4 {
            let digit = DIGITS[(bits >> (18 - 6 * i) & 63) as usize];
            text.push(if i > three.len() { '=' } else { digit.into() });
        }
    }
    text
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    User,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
enum Reply {
    Success {
        request_id: String,
        response: Behavior,
    },
    Error {
        request_id: String,
        error: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "behavior", rename_all = "snake_case")]
enum Behavior {
    Allow {
        #[serde(rename = "updatedInput")]
        updated_input: Value,
        #[serde(rename = "updatedPermissions", skip_serializing_if = "Option::is_none")]
        updated_permissions: Option<Vec<Value>>,
    },
    Deny {
        message: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
enum HostRequest {
    Interrupt,
    Initialize {
        #[serde(
            rename = "appendSystemPrompt",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        append_system_prompt: Option<String>,
        #[serde(
            rename = "promptSuggestions",
            default,
            skip_serializing_if = "std::ops::Not::not"
        )]
        prompt_suggestions: bool,
    },
    GetSettings,
    GetUsage {
        skip_behaviors: bool,
    },
    SetModel {
        model: String,
    },
    StopTask {
        task_id: String,
    },
}
