//! Codex app-server v2 over stdio. Wire fields follow the schemas generated
//! by `codex app-server generate-json-schema` with codex-cli 0.180.0.

mod goals;
pub(crate) mod items;
mod requests;
mod steer;
mod suggestions;
mod usage;

use std::cell::Cell;
use std::collections::VecDeque;
use std::io::{self, Error};
use std::path::Path;
use std::process::ChildStdin;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use async_io::{Async, Timer};
use futures_lite::future::FutureExt;
use futures_lite::io::AsyncWriteExt;
use serde_json::{Value, json};

use super::{
    CodexLaunch, HistoricalMessage, Incoming, LINE_LIMIT, Order, Permissions, Preamble, Reader,
    STOP_TIMEOUT, Update, emit, tell,
};
use crate::goals::{Command as GoalCommand, Goal, Status, Support};
use crate::session::{BlockContent, Command, Event, Outcome, SessionId, SessionInfo};
use items::Items;
use requests::Requests;
use usage::Meters;
pub use usage::limits;

/// Mirrors codexRuntimeModeTurnDefaults and codexLoadPermissions from the T3 adapter.
/// Loading a thread can resume an active goal before turn/start applies its sandbox.
/// Only an explicit full-access choice grants write access at load time.
struct Rules {
    policy: Value,
    approval: Value,
    reviewer: &'static str,
}

impl Rules {
    fn new(permissions: Permissions) -> Self {
        let (policy, approval, reviewer) = match permissions {
            Permissions::Manual | Permissions::Plan => (
                json!({"type":"readOnly","networkAccess":false}),
                json!("untrusted"),
                "user",
            ),
            Permissions::Edits | Permissions::Auto => (
                json!({"type":"workspaceWrite","networkAccess":false}),
                json!("on-request"),
                if permissions == Permissions::Auto {
                    "auto_review"
                } else {
                    "user"
                },
            ),
            Permissions::Bypass => (
                json!({"type":"dangerFullAccess"}),
                json!({"granular":{
                    "mcp_elicitations":true, "request_permissions":false,
                    "rules":false, "sandbox_approval":false, "skill_approval":false
                }}),
                "user",
            ),
        };
        Self {
            policy,
            approval,
            reviewer,
        }
    }

    fn load_sandbox(&self) -> (&'static str, &'static str) {
        if self.policy["type"] == "dangerFullAccess" {
            ("danger-full-access", "dangerFullAccess")
        } else {
            ("read-only", "readOnly")
        }
    }
}

pub(super) async fn exchange(
    stdin: Async<ChildStdin>,
    reader: Reader,
    launch: CodexLaunch,
    input: &Receiver<Box<Order>>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
    exited: &Cell<bool>,
) -> io::Result<()> {
    emit(output, Event::ProcessStarted).await?;
    let mut server = Server {
        stdin,
        reader,
        exited,
        buffered: VecDeque::new(),
        bytes: 0,
    };
    let rules = Rules::new(launch.settings.permissions);
    let (thread, mut serial) = server.connect(&launch, &rules, output).await?;
    let mut items = Items::new(launch.next_block);
    let mut meters = Meters::new(&thread, launch.resume.is_some());
    let mut active: Option<Turn> = None;
    let mut goal = launch.goal;
    let mut sample: Option<suggestions::Sample> = None;
    loop {
        let incoming = match active.as_ref().and_then(|turn| turn.hold) {
            Some(deadline) => {
                let next = async { server.next(input).await.map(Some) };
                let timeout = async {
                    Timer::at(deadline).await;
                    Ok(None)
                };
                if let Some(incoming) = next.or(timeout).await? {
                    incoming
                } else {
                    let paused = server
                        .set_status(&mut serial, &thread.id, Status::Paused)
                        .await?;
                    goal = Some(paused);
                    emit(output, Event::GoalChanged(goal.clone())).await?;
                    active = None;
                    emit(
                        output,
                        Event::TurnFinished {
                            outcome: Outcome::Completed,
                        },
                    )
                    .await?;
                    continue;
                }
            }
            None => server.next(input).await?,
        };
        let Some(incoming) = incoming else { break };
        match incoming {
            Incoming::Command(order) => match *order {
                Order {
                    command: Command::Steer { .. },
                    ..
                } => {
                    let stopping = stop.lock().expect("stop deadline").is_some();
                    if let Some(turn) = active.as_mut().filter(|_| !stopping && !exited.get()) {
                        turn.steer(order, &thread, &mut server, &mut serial, output)
                            .await?;
                    } else {
                        order
                            .reject_steer(output, "The Codex turn has ended.")
                            .await?;
                    }
                }
                ref order @ Order {
                    command: Command::Prompt(ref text),
                    ..
                } => {
                    if active.is_some() {
                        return Err(Error::other(
                            "Wait for Codex to finish before sending another prompt.",
                        ));
                    }
                    if let Some(pending) = &mut sample {
                        pending.supersede();
                    }
                    if stop.lock().expect("stop deadline").is_some() {
                        return Err(Error::other("Stopped before sending the prompt."));
                    }
                    let control = GoalCommand::parse(text, !order.pictures.is_empty())
                        .map(|command| Support::Codex.command(command))
                        .transpose()
                        .map_err(Error::other)?;
                    let mut shown = steer::images(order)?;
                    let mut params = json!({
                        "threadId": thread.id, "cwd": thread.cwd, "model": thread.model,
                        "approvalPolicy": rules.approval, "approvalsReviewer": rules.reviewer,
                        "sandboxPolicy": rules.policy,
                        "collaborationMode": {
                            "mode": launch.settings.interaction,
                            "settings": {"model":thread.model}
                        }
                    });
                    launch
                        .settings
                        .codex_repositories(&launch.cwd, &mut params["sandboxPolicy"])?;
                    if let Some(effort) = &launch.settings.effort {
                        params["effort"] = json!(effort);
                        params["collaborationMode"]["settings"]["reasoning_effort"] = json!(effort);
                    }
                    if let Some(control) = control {
                        if launch
                            .settings
                            .bridge
                            .as_ref()
                            .is_some_and(super::Bridge::board)
                        {
                            return Err(Error::other("Goals are unavailable for board agents."));
                        }
                        order.sent(output).await?;
                        emit(output, started(&thread)).await?;
                        let prepared = server
                            .prepare_goal(&mut serial, &thread.id, control, &mut goal)
                            .await;
                        emit(output, Event::GoalChanged(goal.clone())).await?;
                        match prepared? {
                            goals::Prepared::Control(text) => {
                                if let Some(text) = text {
                                    emit(
                                        output,
                                        Event::BlockCompleted {
                                            block: items.next(),
                                            content: BlockContent::Text(text),
                                            aborted: false,
                                        },
                                    )
                                    .await?;
                                }
                                emit(
                                    output,
                                    Event::TurnFinished {
                                        outcome: Outcome::Completed,
                                    },
                                )
                                .await?;
                                continue;
                            }
                            goals::Prepared::Start(Some(text)) => {
                                shown.push(json!({"type":"text","text":text}))
                            }
                            goals::Prepared::Start(None) => {}
                        }
                    } else {
                        let command = if let Some(Preamble::History(history)) = &order.preamble
                            && server.inject(&thread.id, &mut serial, history).await?
                        {
                            order.with_context(None)?
                        } else {
                            order.for_provider()?
                        };
                        if let Command::Prompt(content) = command.as_ref()
                            && (shown.is_empty() || !content.trim().is_empty())
                        {
                            shown.push(json!({"type":"text","text":content}));
                        }
                    }
                    params["input"] = Value::Array(shown);
                    if stop.lock().expect("stop deadline").is_some() {
                        return Err(Error::other("Stopped before sending the prompt."));
                    }
                    server
                        .write(json!({"id":serial,"method":"turn/start","params":params}))
                        .await?;
                    if control.is_none() {
                        order.sent(output).await?;
                    }
                    let reply = server.wait_for(serial, Waiting::Turn).await?;
                    serial += 1;
                    if let Some(error) = reply.get("error") {
                        emit(
                            output,
                            Event::TurnFinished {
                                outcome: failed(error, &launch.settings),
                            },
                        )
                        .await?;
                        continue;
                    }
                    let id = field(&reply["result"]["turn"], "id")?.to_owned();
                    if id.trim().is_empty() {
                        return Err(Error::other("Codex returned an empty turn ID."));
                    }
                    active = Some(Turn {
                        id: id.clone(),
                        steering: None,
                        interrupt: None,
                        requests: Requests::default(),
                        hold: None,
                        suggestions: order.suggestions.clone().filter(|access| {
                            !text.trim_start().starts_with('/')
                                && !launch
                                    .settings
                                    .bridge
                                    .as_ref()
                                    .is_some_and(super::Bridge::board)
                                && access.generate()
                        }),
                    });
                    if control.is_none() {
                        emit(output, started(&thread)).await?;
                    } else if stop.lock().expect("stop deadline").is_none() {
                        goal = Some(
                            server
                                .set_status(&mut serial, &thread.id, Status::Active)
                                .await?,
                        );
                        emit(output, Event::GoalChanged(goal.clone())).await?;
                    }
                    tell(output, Update::SteerReady(id)).await?;
                }
                Order {
                    command: Command::Interrupt,
                    ..
                } => {
                    let Some(turn) = &mut active else {
                        *stop.lock().expect("stop deadline") = None;
                        continue;
                    };
                    if turn.interrupt.is_none() {
                        if goal.as_ref().is_some_and(Goal::active) {
                            goal = Some(
                                server
                                    .set_status(&mut serial, &thread.id, Status::Paused)
                                    .await?,
                            );
                            emit(output, Event::GoalChanged(goal.clone())).await?;
                        }
                        if turn.hold.is_some() {
                            active = None;
                            *stop.lock().expect("stop deadline") = None;
                            emit(output, Event::Sent(Command::Interrupt)).await?;
                            emit(
                                output,
                                Event::TurnFinished {
                                    outcome: Outcome::Interrupted,
                                },
                            )
                            .await?;
                            continue;
                        }
                        let params = json!({"threadId": thread.id, "turnId": turn.id});
                        server
                            .write(json!({"id":serial, "method":"turn/interrupt", "params":params}))
                            .await?;
                        turn.interrupt = Some(serial);
                        serial += 1;
                        emit(output, Event::Sent(Command::Interrupt)).await?;
                    }
                }
                Order {
                    command: Command::Answer { request, decision },
                    ..
                } => {
                    if let Some(turn) = &mut active
                        && turn.interrupt.is_none()
                        && let Some(reply) = turn.requests.answer(&request, &decision)
                    {
                        server.write(reply).await?;
                        emit(output, Event::Sent(Command::Answer { request, decision })).await?;
                    }
                }
            },
            Incoming::Line(line) => {
                let message: Value = serde_json::from_str(&line)?;
                let Some(method) = message["method"].as_str() else {
                    if let Some(turn) = active.as_mut()
                        && turn.steer_receipt(&message, output).await?
                    {
                        continue;
                    }
                    if let Some(sample) = sample.take_if(|s| s.matches(&message)) {
                        sample.receive(&message["result"], &thread, output).await?;
                        continue;
                    }
                    // turn/interrupt is acknowledged separately from turn/completed.
                    if message.get("error").is_some()
                        && let Some(id) = active.as_ref().and_then(|turn| turn.interrupt)
                        && message["id"] == id
                    {
                        return Err(Error::other("Codex could not interrupt this turn."));
                    }
                    continue;
                };
                let params = &message["params"];
                match method {
                    // A backend of the user's own has nothing to do with their plan.
                    "account/rateLimits/updated" if launch.backend.is_none() => {
                        let limits = limits(&params["rateLimits"]);
                        tell(output, Update::Limits(limits)).await?;
                        continue;
                    }
                    "thread/tokenUsage/updated" => {
                        if let Some(event) = meters.read(params, active.is_some()) {
                            emit(output, event).await?;
                        }
                        continue;
                    }
                    "thread/started" => meters.started(&params["thread"]),
                    "thread/goal/updated" | "thread/goal/cleared"
                        if params["threadId"] == thread.id.as_str() =>
                    {
                        let changed = if method == "thread/goal/updated" {
                            Some(goals::read(&params["goal"])?)
                        } else {
                            None
                        };
                        if changed != goal {
                            goal = changed;
                            emit(output, Event::GoalChanged(goal.clone())).await?;
                        }
                        if !goal.as_ref().is_some_and(Goal::active)
                            && active.as_ref().is_some_and(|turn| turn.hold.is_some())
                        {
                            active = None;
                            emit(
                                output,
                                Event::TurnFinished {
                                    outcome: Outcome::Completed,
                                },
                            )
                            .await?;
                        }
                        continue;
                    }
                    "turn/started" if params["threadId"] == thread.id.as_str() => {
                        let id = field(&params["turn"], "id")?;
                        if let Some(turn) = active.as_mut()
                            && turn.id == id
                        {
                            continue;
                        }
                        if let Some(turn) = active.as_mut().filter(|turn| turn.hold.is_some()) {
                            if id.trim().is_empty() {
                                return Err(Error::other("Codex returned an empty turn ID."));
                            }
                            turn.hold = None;
                            turn.id = id.to_owned();
                            tell(output, Update::SteerReady(turn.id.clone())).await?;
                        } else if !exited.get() {
                            // A resumed or late goal must never run outside an owned turn.
                            if goal.as_ref().is_some_and(Goal::active) {
                                goal = Some(
                                    server
                                        .set_status(&mut serial, &thread.id, Status::Paused)
                                        .await?,
                                );
                                emit(output, Event::GoalChanged(goal.clone())).await?;
                            }
                            server
                                .write(json!({"id":serial,"method":"turn/interrupt",
                                "params":{"threadId":thread.id,"turnId":id}}))
                                .await?;
                            serial += 1;
                        }
                        continue;
                    }
                    // A subagent can go on after the turn that started it.
                    "turn/completed" if active.is_none() => {
                        for spent in meters.take() {
                            tell(output, Update::Spent(spent)).await?;
                        }
                    }
                    _ => {}
                }
                let current = active
                    .as_mut()
                    .filter(|_| params["threadId"] == thread.id.as_str());
                if let Some(id) = message.get("id") {
                    if exited.get() {
                        continue;
                    }
                    if let Some(turn) = current
                        && turn.interrupt.is_none()
                        && params["turnId"] == turn.id
                        && let Some(event) = turn.requests.open(id, method, params, &items)?
                    {
                        emit(output, event).await?;
                    } else {
                        server.write(requests::reject(id, method)).await?;
                    }
                    continue;
                }
                let Some(turn) = current else { continue };
                match method {
                    "turn/completed" if params["turn"]["id"] == turn.id && turn.hold.is_none() => {
                        turn.end_steer(output).await?;
                        let outcome = match params["turn"]["status"].as_str() {
                            Some("completed") => Outcome::Completed,
                            Some("interrupted") => Outcome::Interrupted,
                            _ => failed(&params["turn"]["error"], &launch.settings),
                        };
                        if turn.interrupt.is_some() {
                            *stop.lock().expect("stop deadline") = None;
                        }
                        // Nothing can answer these any more.
                        for event in turn.requests.withdraw_all() {
                            emit(output, event).await?;
                        }
                        items.clear();
                        for spent in meters.take() {
                            tell(output, Update::Spent(spent)).await?;
                        }
                        if outcome == Outcome::Completed
                            && turn.interrupt.is_none()
                            && goal.as_ref().is_some_and(Goal::active)
                        {
                            turn.hold = Some(Instant::now() + Duration::from_secs(5));
                        } else {
                            let predict = outcome == Outcome::Completed
                                && turn.interrupt.is_none()
                                && sample.is_none()
                                && !exited.get()
                                && input.is_empty()
                                && stop.lock().expect("stop deadline").is_none();
                            if predict
                                && let Some(access) =
                                    turn.suggestions.take().filter(|a| a.generate())
                            {
                                let pending = suggestions::Sample::new(serial, &turn.id, access);
                                serial += 1;
                                if server.write(pending.request(&thread)).await.is_ok() {
                                    sample = Some(pending);
                                }
                            }
                            active = None;
                            emit(output, Event::TurnFinished { outcome }).await?;
                        }
                    }
                    "serverRequest/resolved" => {
                        if let Some(event) = turn.requests.withdraw(&params["requestId"]) {
                            emit(output, event).await?;
                        }
                    }
                    _ if params["turnId"] == turn.id => {
                        for event in items.decode(method, params)? {
                            emit(output, event).await?;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if let Some(turn) = &mut active {
        turn.end_steer(output).await?;
    }
    Ok(())
}

struct Turn {
    id: String,
    steering: Option<(u64, Box<Order>)>,
    suggestions: Option<super::suggestions::Access>,
    interrupt: Option<u64>,
    requests: Requests,
    // Codex starts the next native turn itself. Keep the same Globe turn open meanwhile.
    hold: Option<Instant>,
}

fn started(thread: &SessionInfo) -> Event {
    Event::TurnStarted {
        session: thread.id.clone(),
        model: thread.model.clone(),
        cwd: thread.cwd.clone(),
    }
}

#[derive(PartialEq)]
enum Waiting {
    Load,
    Turn,
    Control,
}

struct Server<'a> {
    stdin: Async<ChildStdin>,
    reader: Reader,
    exited: &'a Cell<bool>,
    buffered: VecDeque<String>,
    bytes: usize,
}

impl Server<'_> {
    fn defer(&mut self, line: String) -> io::Result<()> {
        self.bytes += line.len();
        if self.bytes > LINE_LIMIT as usize || self.buffered.len() >= 1024 {
            return Err(Error::other("Too many Codex events before its response."));
        }
        self.buffered.push_back(line);
        Ok(())
    }

    async fn next(&mut self, input: &Receiver<Box<Order>>) -> io::Result<Option<Incoming>> {
        if let Some(line) = self.buffered.pop_front() {
            self.bytes -= line.len();
            return Ok(Some(Incoming::Line(line)));
        }
        self.reader.next(Some(input), self.exited).await
    }

    async fn connect(
        &mut self,
        launch: &CodexLaunch,
        rules: &Rules,
        output: &Sender<Update>,
    ) -> io::Result<(SessionInfo, u64)> {
        self.write(json!({"method":"initialize","id":0,"params":{
            "capabilities": {"experimentalApi":true},
            "clientInfo":{"name":"globe","title":"Globe ADE","version":env!("CARGO_PKG_VERSION")}
        }}))
        .await?;
        if !self.reply(0).await?["result"].is_object() {
            return Err(Error::other(
                "Codex initialization failed. Check your CLI version.",
            ));
        }
        self.write(json!({"method":"initialized","params":{}}))
            .await?;
        let cwd = launch
            .cwd
            .to_str()
            .ok_or_else(|| Error::other("Codex requires a UTF-8 project path."))?;
        let (sandbox, loaded) = rules.load_sandbox();
        let mut params = json!({
            "cwd":cwd,"sandbox":sandbox,"approvalPolicy":rules.approval,"approvalsReviewer":rules.reviewer,
            "config":{"projects":untrusted(&launch.cwd)}
        });
        let board = launch
            .settings
            .bridge
            .as_ref()
            .is_some_and(super::Bridge::board);
        if board {
            self.board_config(cwd, &mut params["config"]).await?;
            params["modelProvider"] = json!("openai");
        } else if let Some(tools) = &launch.settings.tools {
            let servers = launch
                .settings
                .mcp_servers(super::servers::Client::Codex, &launch.cwd);
            if !servers.is_empty() {
                params["config"]["mcp_servers"] = Value::Object(servers);
            }
            if !tools.disabled_skills.is_empty() {
                let rules = tools
                    .disabled_skills
                    .iter()
                    .map(|name| json!({"name":name,"enabled":false}))
                    .collect::<Vec<_>>();
                params["config"]["skills"] = json!({"config":rules});
            }
        }
        if let Some(bridge) = &launch.settings.bridge {
            params["config"]["mcp_servers"]["globe"] = bridge.server()?;
            if bridge.board() {
                params["config"]["mcp_servers"]["globe"]["default_tools_approval_mode"] =
                    json!("approve");
            }
        }
        if let Some(told) = &launch.told {
            params["developerInstructions"] = json!(told);
        }
        if let Some(model) = &launch.settings.model {
            params["model"] = json!(model);
        }
        if !board && let Some(provider) = &launch.backend {
            params["modelProvider"] = json!(provider);
        }
        let method = if let Some(id) = &launch.resume {
            params["threadId"] = json!(id);
            params["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            "thread/start"
        };
        let request = if board { 2 } else { 1 };
        self.write(json!({"method":method,"id":request,"params":params}))
            .await?;
        let reply = self.wait_for(request, Waiting::Load).await?;
        if reply.get("error").is_some() {
            if launch.resume.is_some() {
                emit(output, Event::ResumeFailed).await?;
            }
            return Err(Error::other(
                "Codex could not open the thread. Check the selected model, provider and sign-in.",
            ));
        }
        let result = &reply["result"];
        let id = SessionId::new(field(&result["thread"], "id")?);
        let model = field(result, "model")?;
        let actual_cwd = field(result, "cwd")?;
        if (board && result["modelProvider"] != "openai")
            || launch.resume.as_ref().is_some_and(|saved| saved != &id)
            || launch
                .settings
                .model
                .as_ref()
                .is_some_and(|requested| requested != model)
            || launch
                .backend
                .as_ref()
                .is_some_and(|provider| result["modelProvider"] != *provider)
            || (cwd != actual_cwd
                && launch.cwd.canonicalize()? != Path::new(actual_cwd).canonicalize()?)
        {
            return Err(Error::other(
                "Codex opened a different thread, project, model or provider.",
            ));
        }
        if result["sandbox"]["type"] != loaded
            || (loaded == "readOnly" && result["sandbox"]["networkAccess"] == true)
            || result["approvalPolicy"] != rules.approval
            || result["approvalsReviewer"] != rules.reviewer
        {
            return Err(Error::other(
                "Codex did not apply the permissions chosen for this thread.",
            ));
        }
        let thread = SessionInfo {
            id,
            model: model.to_owned(),
            cwd: cwd.to_owned(),
        };
        Ok((thread, request + 1))
    }

    // Codex merges per-thread overrides with the user's settings. Supplying
    // only Globe's server leaves every inherited server active as well.
    async fn board_config(&mut self, cwd: &str, config: &mut Value) -> io::Result<()> {
        self.write(json!({"method":"config/read","id":1,"params":{
            "cwd":cwd, "includeLayers":false
        }}))
        .await?;
        let reply = self.reply(1).await?;
        let inherited = &reply["result"]["config"];
        for field in ["mcp_servers", "plugins"] {
            let entries = inherited[field].as_object().ok_or_else(|| {
                Error::other(
                    "Codex could not confirm which tools are active. Update Codex and try again.",
                )
            })?;
            for name in entries.keys() {
                if field == "mcp_servers" && name == "globe" {
                    return Err(Error::other(
                        "A configured Codex server already uses the name globe. Rename it before starting a board agent.",
                    ));
                }
                config[field][name] = json!({"enabled":false});
            }
        }
        config["agents"] = json!({"enabled":false});
        config["features"] = json!({
            "hooks":false, "memories":false, "apps":false, "multi_agent":false,
            "multi_agent_v2":false, "external_agent_memory_import":false
        });
        config["notify"] = json!([]);
        Ok(())
    }

    async fn write(&mut self, message: Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(&message)?;
        line.push(b'\n');
        if line.len() as u64 >= LINE_LIMIT {
            return Err(Error::other(
                "The Codex request exceeded the 16 MiB message limit.",
            ));
        }
        self.stdin
            .write_all(&line)
            .or(async {
                Timer::after(STOP_TIMEOUT).await;
                Err(Error::other("Codex stopped reading requests."))
            })
            .await
    }

    async fn inject(
        &mut self,
        thread: &SessionId,
        serial: &mut u64,
        history: &[HistoricalMessage],
    ) -> io::Result<bool> {
        let items = history
            .iter()
            .map(|message| {
                let (role, kind, text) = match message {
                    HistoricalMessage::User(text) => ("user", "input_text", text),
                    HistoricalMessage::Assistant(text) => ("assistant", "output_text", text),
                };
                json!({"type":"message","role":role,"content":[{"type":kind,"text":text}]})
            })
            .collect::<Vec<_>>();
        let id = *serial;
        *serial += 1;
        self.write(json!({"id":id,"method":"thread/inject_items","params":{"threadId":thread,"items":items}})).await?;
        let reply = self.reply(id).await?;
        // Only method-not-found guarantees the remote history was untouched.
        if reply["error"]["code"] == -32601 {
            return Ok(false);
        }
        if reply.get("error").is_some() || !reply["result"].is_object() {
            return Err(Error::other(
                "Codex couldn’t confirm the conversation history. Your request was not sent.",
            ));
        }
        Ok(true)
    }

    // A prompt remains queued until Codex accepts the thread configuration.
    // The process supervisor still handles Stop while a reply is pending.
    async fn reply(&mut self, id: u64) -> io::Result<Value> {
        self.wait_for(id, Waiting::Control).await
    }

    async fn wait_for(&mut self, id: u64, waiting: Waiting) -> io::Result<Value> {
        let read = async {
            while let Some(Incoming::Line(line)) = self.reader.next(None, self.exited).await? {
                let message: Value = serde_json::from_str(&line)?;
                if let Some(method) = message["method"].as_str() {
                    // During activation the turn can already stream, finish, or ask for approval.
                    if waiting == Waiting::Turn
                        || method == "turn/started"
                        || (waiting == Waiting::Load
                            && matches!(method, "thread/goal/updated" | "thread/goal/cleared"))
                    {
                        self.defer(line)?;
                    } else if let Some(request) = message.get("id") {
                        self.write(requests::reject(request, method)).await?;
                    }
                } else if message["id"] == id {
                    return Ok(message);
                } else if message["id"].as_u64().is_some_and(|other| other < id) {
                    // A previous sample can settle while the next turn starts. Its usage still counts.
                    self.defer(line)?;
                }
            }
            Err(Error::other("Codex closed the connection before replying."))
        };
        read.or(async {
            Timer::after(Duration::from_secs(30)).await;
            Err(Error::other("Codex did not reply within 30 seconds."))
        })
        .await
    }
}

/// Every folder whose settings Codex would read for a thread in `cwd`, marked as
/// one that the user doesn't trust.
///
/// Without this, opening a thread that may write makes Codex save the project as
/// trusted in the user's own settings, and nobody is asked. It then starts the
/// MCP servers, hooks and rules in the project's `.codex` folder, which are
/// commands that somebody else may have written.
fn untrusted(cwd: &Path) -> Value {
    // Codex looks a folder up by the path it was given and by the real one.
    let real = cwd.canonicalize().unwrap_or_default();
    let folders = cwd.ancestors().chain(real.ancestors());
    let marked = folders.filter_map(|folder| {
        let folder = folder.to_str().filter(|folder| !folder.is_empty())?;
        Some((folder.to_owned(), json!({"trust_level":"untrusted"})))
    });
    Value::Object(marked.collect())
}

fn field<'a>(object: &'a Value, key: &str) -> io::Result<&'a str> {
    object[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::other(format!("Codex omitted {key}.")))
}

fn failed(error: &Value, settings: &super::Settings) -> Outcome {
    let mut message = error["message"]
        .as_str()
        .unwrap_or("Codex could not finish this turn.")
        .to_owned();
    settings.redact(&mut message);
    Outcome::Failed {
        errors: vec![message],
    }
}
