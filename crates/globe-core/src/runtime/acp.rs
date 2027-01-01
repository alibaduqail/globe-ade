//! ACP over newline-delimited JSON-RPC. Negotiation follows
//! packages/effect-acp/src/client.ts.

mod check;
mod commands;
mod home;
mod setup;
mod turn;
mod v2;
pub use check::{Auth, Check, Method, Report, check};
pub use commands::Commands;
pub(super) use commands::Session;
pub use setup::AcpModels;

use super::{
    Incoming, InteractionMode, LINE_LIMIT, Order, Permissions, Reader, Settings, Update, emit,
    tell, write_line,
};
use crate::session::{Command, Event, Outcome, SessionId};
use crate::usage::{Spent, Tokens};
use async_channel::{Receiver, Sender};
use async_io::Async;
use serde_json::{Value, json};
use std::cell::Cell;
use std::io::{self, Error};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command as Process};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use turn::{Close, Turn};

pub(super) enum SessionPolicy {
    AgentManaged,
    KiroSupervised,
}

impl SessionPolicy {
    pub(super) fn for_command(program: &Path, args: &[String]) -> Self {
        // Resolving the preset's symlink can lose the kiro-cli filename.
        let has = |flag: &str| args.iter().any(|arg| arg == flag);
        if has("acp")
            && has("--agent-engine=v3")
            && (has("--auth-method=cli") || program.file_name().is_some_and(|s| s == "kiro-cli"))
        {
            Self::KiroSupervised
        } else {
            Self::AgentManaged
        }
    }
}

pub fn can_negotiate_plan(program: &Path, args: &[String]) -> bool {
    !super::pi::selected(args)
        && !super::opencode::selected(program, args)
        && matches!(
            SessionPolicy::for_command(program, args),
            SessionPolicy::AgentManaged
        )
}

pub(super) struct Launch {
    pub session: Arc<Session>,
    pub policy: SessionPolicy,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub resume: Option<SessionId>,
    pub settings: Settings,
    pub next_block: u64,
    pub next_request: u64,
}

impl Launch {
    pub fn configure(&self, process: &mut Process) -> io::Result<()> {
        if !Path::new(process.get_program()).is_absolute() || !self.cwd.is_absolute() {
            return Err(Error::other(
                "ACP needs absolute paths for the agent and project.",
            ));
        }
        if self.settings.permissions != Permissions::Manual
            || self.settings.effort.is_some()
            || (self.settings.interaction == InteractionMode::Plan
                && !can_negotiate_plan(Path::new(process.get_program()), &self.args))
        {
            return Err(Error::other(
                "This ACP agent manages its own permissions and reasoning effort. Turn off Plan and use provider-managed settings.",
            ));
        }
        // A configured command uses its own sign-in. Do not forward a parent
        // agent's credentials, messaging channel or interpreter options.
        process.args(&self.args).env_clear();
        for key in [
            "HOME",
            "USER",
            "LOGNAME",
            "SHELL",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(key) {
                process.env(key, value);
            }
        }
        if let Some(config) = &self.settings.config_home {
            let program = Path::new(process.get_program());
            if super::pi::selected(&self.args) || super::opencode::selected(program, &self.args) {
                return Err(Error::new(
                    io::ErrorKind::Unsupported,
                    "Private configuration works only with ACP agents.",
                ));
            }
            for (key, folder) in home::prepare(config)? {
                process.env(key, folder);
            }
        }
        Ok(())
    }
}

struct Connection<'a> {
    v2: Option<v2::Session>,
    pending_commands: Option<(String, Commands)>,
    stdin: Async<ChildStdin>,
    reader: Reader,
    exited: &'a Cell<bool>,
    next: u64,
    hide_errors: bool,
}

impl Connection<'_> {
    async fn write(&mut self, mut message: Value) -> io::Result<()> {
        message["jsonrpc"] = json!("2.0");
        let line = serde_json::to_string(&message)?;
        if line.len() as u64 + 1 >= LINE_LIMIT {
            return Err(Error::other(
                "The ACP request exceeded the 16 MiB message limit.",
            ));
        }
        write_line(&mut self.stdin, line).await
    }

    async fn request(&mut self, method: &str, params: &Value) -> io::Result<u64> {
        let id = self.next;
        self.next += 1;
        self.write(json!({"id":id,"method":method,"params":params}))
            .await?;
        Ok(id)
    }

    async fn reject(&mut self, id: Value, method: &str) -> io::Result<()> {
        if self.exited.get() {
            return Ok(());
        }
        let reply = match method {
            "session/request_permission" => permission(id, None),
            "elicitation/create" => cancel_form(id),
            _ => {
                json!({"id":id,"error":{"code":-32601,"message":"Unsupported ACP client method."}})
            }
        };
        self.write(reply).await
    }

    async fn withdraw(
        &mut self,
        turn: &mut Turn,
        reason: Close<'_>,
        output: &Sender<Update>,
    ) -> io::Result<()> {
        let ended = reason.ended();
        for (reply, event) in turn.withdraw(reason) {
            if let Some(reply) = reply
                && !self.exited.get()
            {
                // A final result still counts if the agent already closed stdin.
                match self.write(reply).await {
                    Err(error) if ended && error.kind() == io::ErrorKind::BrokenPipe => {}
                    result => result?,
                }
            }
            emit(output, event).await?;
        }
        Ok(())
    }
}

fn cancel_form(id: Value) -> Value {
    json!({"id":id,"result":{"action":"cancel"}})
}

fn permission(id: Value, selected: Option<&str>) -> Value {
    let outcome = match selected {
        Some(choice) => json!({"outcome":"selected","optionId":choice}),
        None => json!({"outcome":"cancelled"}),
    };
    json!({"id":id,"result":{"outcome":outcome}})
}

enum Frame {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: u64,
        result: io::Result<Value>,
    },
}

fn frame(line: &str, hide_errors: bool) -> io::Result<Frame> {
    let mut msg: Value = serde_json::from_str(line)?;
    if msg["jsonrpc"] != "2.0" {
        return Err(Error::other("Expected an ACP JSON-RPC 2.0 message."));
    }
    if let Some(method) = msg["method"].as_str().map(str::to_owned) {
        let params = msg["params"].take();
        if !msg["id"].is_null() {
            let id = msg["id"].take();
            if !(id.is_string() || id.is_i64() || id.is_u64()) {
                return Err(Error::other("Invalid ACP request ID."));
            }
            return Ok(Frame::Request { id, method, params });
        }
        return Ok(Frame::Notification { method, params });
    }
    let id = msg["id"]
        .as_u64()
        .ok_or_else(|| Error::other("Invalid ACP response ID."))?;
    let result = if let Some(error) = msg.get("error") {
        // Some agents echo session/new parameters, including private MCP environment values.
        if hide_errors && error["code"] == -32000 {
            Err(Error::new(
                io::ErrorKind::PermissionDenied,
                "Sign in through the agent and try again.",
            ))
        } else if hide_errors {
            Err(Error::other("The agent rejected the request."))
        } else {
            let message = error["message"]
                .as_str()
                .unwrap_or("The agent rejected the request.");
            Err(Error::other(message.to_owned()))
        }
    } else if msg["result"].is_object() {
        Ok(msg["result"].take())
    } else {
        Err(Error::other("Missing ACP response result."))
    };
    Ok(Frame::Response { id, result })
}

fn outcome(result: io::Result<Value>, hide_errors: bool) -> Outcome {
    let error = match result {
        Err(error) => error.to_string(),
        Ok(response) => match response["stopReason"].as_str() {
            Some("end_turn") => return Outcome::Completed,
            Some("cancelled") => return Outcome::Interrupted,
            Some("error") if !hide_errors => response["error"]["message"]
                .as_str()
                .unwrap_or("The ACP agent failed the request."),
            Some("error") => "The ACP agent failed the request.",
            Some("refusal") => "The ACP agent refused the request.",
            Some("max_tokens") => "The ACP agent reached its output token limit.",
            Some("max_turn_requests") => "The ACP agent reached its request limit for this turn.",
            _ => "The ACP agent returned an unknown stop reason.",
        }
        .to_owned(),
    };
    Outcome::Failed {
        errors: vec![error],
    }
}

// T3 counts ACP cache reads and writes as subsets of input. The native
// ledger adds them separately, so passing total input would double count.
fn usage(response: &Value) -> Option<Tokens> {
    let usage = &response["usage"];
    let input = usage["inputTokens"].as_u64()?;
    let cache_read = usage["cachedReadTokens"].as_u64().unwrap_or(0).min(input);
    let cache_write = usage["cachedWriteTokens"]
        .as_u64()
        .unwrap_or(0)
        .min(input - cache_read);
    Some(Tokens {
        input: input - cache_read - cache_write,
        cache_read,
        cache_write,
        output: usage["outputTokens"].as_u64()?,
    })
}

pub(super) async fn exchange(
    stdin: Async<ChildStdin>,
    stdout: Async<ChildStdout>,
    launch: Launch,
    input: &Receiver<Box<Order>>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
    exited: &Cell<bool>,
) -> io::Result<()> {
    emit(output, Event::ProcessStarted).await?;
    let mut agent = Connection {
        v2: None,
        pending_commands: None,
        stdin,
        reader: Reader::new(stdout),
        exited,
        next: 0,
        hide_errors: launch.settings.bridge.is_some() || launch.settings.tools.is_some(),
    };
    let ready = agent.open(&launch, output).await?;
    agent.reader.drain_before_prompt = ready.plan.is_some() || agent.v2.is_some();
    let info = &ready.info;
    if let Some((id, commands)) = agent.pending_commands.take()
        && id == info.id.as_str()
    {
        launch.session.set_commands(commands);
    }
    let mut next_block = launch.next_block;
    let mut next_request = launch.next_request;
    let mut active: Option<Turn> = None;
    let mut predictions = None;
    while let Some(incoming) = agent.reader.next(Some(input), exited).await? {
        let message = match incoming {
            Incoming::Command(order) => {
                match order.for_provider()?.as_ref() {
                    Command::Steer { .. } => {
                        order
                            .reject_steer(
                                output,
                                "This agent requires a new turn for this message.",
                            )
                            .await?
                    }
                    Command::Prompt(text) => {
                        if active.is_some() {
                            return Err(Error::other(
                                "Wait for the ACP agent to finish before sending another prompt.",
                            ));
                        }
                        if stop.lock().expect("stop deadline").is_some() {
                            return Err(Error::other("Stopped before sending the prompt."));
                        }
                        let mut params = ready.prompt(&order, text)?;
                        let id = agent.request("session/prompt", &params).await?;
                        let echo = agent
                            .v2
                            .as_ref()
                            .map(|_| v2::Echo::new(params["prompt"].take()));
                        predictions = order.suggestions.clone().filter(|_| {
                            launch.settings.prompt_suggestions
                                && !text.trim_start().starts_with('/')
                                && !launch
                                    .settings
                                    .bridge
                                    .as_ref()
                                    .is_some_and(super::Bridge::board)
                        });
                        order.sent(output).await?;
                        active = Some(Turn::new(id, echo));
                        emit(
                            output,
                            Event::TurnStarted {
                                session: info.id.clone(),
                                model: info.model.clone(),
                                cwd: info.cwd.clone(),
                            },
                        )
                        .await?;
                    }
                    Command::Interrupt => {
                        predictions = None;
                        let Some(turn) = &mut active else {
                            *stop.lock().expect("stop deadline") = None;
                            emit(output, Event::Stopped).await?;
                            continue;
                        };
                        if !turn.cancelling {
                            agent.write(json!({"method":"session/cancel","params":{"sessionId":info.id}})).await?;
                            order.sent(output).await?;
                            agent.withdraw(turn, Close::Interrupt, output).await?;
                        }
                    }
                    Command::Answer { request, decision } => {
                        let stopping = stop.lock().expect("stop deadline").is_some();
                        if !stopping
                            && let Some(turn) = active.as_mut()
                            && let Some((reply, event)) = turn.answer(request, decision)
                        {
                            agent.write(reply).await?;
                            emit(output, event).await?;
                        }
                    }
                }
                continue;
            }
            Incoming::Line(line) => frame(&line, agent.hide_errors)?,
        };
        let result = match message {
            Frame::Request {
                id,
                method,
                mut params,
            } => {
                if exited.get() {
                    continue;
                }
                if agent.v2.is_some() && method == "session/request_permission" {
                    if params["subject"]["type"] != "tool_call"
                        || !params["subject"]["toolCall"].is_object()
                    {
                        agent.reject(id, &method).await?;
                        continue;
                    }
                    params["toolCall"] = params["subject"]["toolCall"].take();
                }
                let stopping = stop.lock().expect("stop deadline").is_some();
                if !stopping
                    && let Some(turn) = active.as_mut()
                    && let Some(events) = turn.open(
                        &id,
                        &method,
                        &params,
                        &info.id,
                        &mut next_block,
                        &mut next_request,
                    )?
                {
                    for event in events {
                        emit(output, event).await?;
                    }
                } else {
                    agent.reject(id, &method).await?;
                }
                continue;
            }
            Frame::Notification { method, params } if method == "$/cancel_request" => {
                if let Some(turn) = active.as_mut() {
                    agent
                        .withdraw(turn, Close::Request(&params["requestId"]), output)
                        .await?;
                }
                continue;
            }
            Frame::Notification { method, mut params } => {
                if method != "session/update" || params["sessionId"] != info.id.as_str() {
                    continue;
                }
                let replay = params["_meta"]["isReplay"] == true;
                let update = &mut params["update"];
                if let Some(v2) = &mut agent.v2 {
                    v2.user_message(update, if replay { None } else { active.as_mut() });
                    if replay {
                        continue;
                    }
                    v2::config(update);
                }
                if let Some(plan) = &ready.plan {
                    plan.check_update(update, &info.model)?;
                }
                if update["sessionUpdate"] == "prompt_suggestions_update" {
                    if !replay
                        && predictions
                            .as_ref()
                            .is_some_and(super::suggestions::Access::enabled)
                    {
                        tell(
                            output,
                            Update::Suggestion(super::suggestions::acp_text(update)),
                        )
                        .await?;
                    }
                    continue;
                }
                if let Some(commands) = Commands::update(update) {
                    launch.session.set_commands(commands);
                    continue;
                }
                let Some(turn) = active.as_mut() else {
                    continue;
                };
                if agent.v2.is_some()
                    && update["sessionUpdate"] == "state_update"
                    && update["state"] == "idle"
                {
                    if turn.echo.is_some()
                        && !(turn.cancelling && update["stopReason"] == "cancelled")
                    {
                        continue;
                    }
                    if update["stopReason"].is_null() {
                        update["stopReason"] = json!("end_turn");
                    }
                    Ok(update.take())
                } else {
                    for event in turn.update(update, &mut next_block, &info.model)? {
                        if let Event::ToolFinished { call, .. } = &event {
                            agent.withdraw(turn, Close::Tool(call), output).await?;
                        }
                        emit(output, event).await?;
                    }
                    continue;
                }
            }
            Frame::Response { id, result } => {
                // A successful v2 response only acknowledges delivery. It can even
                // follow the idle update that completed the associated turn.
                if active.as_ref().is_none_or(|t| t.id != id)
                    || (agent.v2.is_some() && result.is_ok())
                {
                    continue;
                }
                result
            }
        };
        let mut turn = active.take().expect("matched an active ACP prompt");
        if turn.cancelling {
            *stop.lock().expect("stop deadline") = None;
        }
        if let Some(tokens) = result.as_ref().ok().and_then(usage) {
            tell(
                output,
                Update::Spent(Spent {
                    model: info.model.clone(),
                    tokens,
                }),
            )
            .await?;
        }
        let outcome = outcome(result, agent.hide_errors);
        agent.withdraw(&mut turn, Close::Finish, output).await?;
        for event in turn.finish(outcome != Outcome::Completed) {
            emit(output, event).await?;
        }
        emit(output, Event::TurnFinished { outcome }).await?;
    }
    if active.is_some() {
        return Err(Error::other("The ACP agent disconnected during its reply."));
    }
    Ok(())
}
