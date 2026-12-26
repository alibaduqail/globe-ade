//! Codex app-server v2 over stdio. Wire fields follow the schemas generated
//! by `codex app-server generate-json-schema` with codex-cli 0.179.0.

pub(crate) mod items;
mod requests;
mod usage;

use std::cell::Cell;
use std::io::{self, Error};
use std::path::Path;
use std::process::{ChildStdin, ChildStdout};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use async_io::{Async, Timer};
use futures_lite::future::FutureExt;
use futures_lite::io::AsyncWriteExt;
use serde_json::{Value, json};

use super::{
    CodexLaunch, Incoming, LINE_LIMIT, Order, Permissions, Reader, STOP_TIMEOUT, Shared, Update,
    emit, tell,
};
use crate::session::{Command, Event, Outcome, SessionId, SessionInfo};
use items::Items;
use requests::Requests;
use usage::Meters;
pub use usage::limits;

/// What [`Permissions`] mean to Codex.
struct Rules {
    /// The sandbox, as a thread names it.
    sandbox: &'static str,
    /// The same sandbox, as a turn sets it and as Codex reports it.
    policy: Value,
    approval: &'static str,
    reviewer: &'static str,
}

impl Rules {
    fn new(permissions: Permissions) -> Self {
        let sandboxed = |reviewer| Self {
            sandbox: "workspace-write",
            policy: json!({ "type":"workspaceWrite", "networkAccess":false }),
            approval: "on-request",
            reviewer,
        };
        match permissions {
            // Globe offers no plan for Codex, and this asks about the most.
            Permissions::Plan | Permissions::Manual | Permissions::Edits => sandboxed("user"),
            Permissions::Auto => sandboxed("auto_review"),
            Permissions::Bypass => Self {
                sandbox: "danger-full-access",
                policy: json!({ "type":"dangerFullAccess" }),
                approval: "never",
                reviewer: "user",
            },
        }
    }
}

pub(super) async fn exchange(
    stdin: Async<ChildStdin>,
    stdout: Async<ChildStdout>,
    launch: CodexLaunch,
    input: &Receiver<Order>,
    output: &Sender<Update>,
    shared: &Shared,
    exited: &Cell<bool>,
) -> io::Result<()> {
    emit(output, Event::ProcessStarted).await?;
    let mut server = Server {
        stdin,
        reader: Reader::new(stdout),
        exited,
    };
    let rules = Rules::new(launch.settings.permissions);
    let thread = server.connect(&launch, &rules, output).await?;
    let mut items = Items::new(launch.next_block);
    let mut meters = Meters::new(&thread, launch.resume.is_some());
    let mut active: Option<Turn> = None;
    let mut serial = 2;
    while let Some(incoming) = server.reader.next(Some(input), exited).await? {
        match incoming {
            Incoming::Command(
                ref order @ Order {
                    command: Command::Prompt(ref text),
                    ..
                },
            ) => {
                if active.is_some() {
                    return Err(Error::other(
                        "Wait for Codex to finish before sending another prompt.",
                    ));
                }
                if shared.stop.lock().expect("stop deadline").is_some() {
                    return Err(Error::other("Stopped before sending the prompt."));
                }
                let note = shared.note();
                let words = |text: &String| json!({"type":"text","text":text});
                let mut shown: Vec<_> = note.iter().map(words).collect();
                let files = order.files()?;
                for file in &files {
                    let file = file
                        .to_str()
                        .ok_or_else(|| Error::other("Codex requires a UTF-8 path to a picture."))?;
                    shown.push(json!({"type":"localImage","path":file}));
                }
                if files.is_empty() || !text.trim().is_empty() {
                    shown.push(words(text));
                }
                let mut params = json!({
                    "threadId": thread.id, "cwd": thread.cwd, "model": thread.model,
                    "approvalPolicy": rules.approval, "approvalsReviewer": rules.reviewer,
                    "sandboxPolicy": rules.policy,
                    "input": shown
                });
                if let Some(effort) = &launch.settings.effort {
                    params["effort"] = json!(effort);
                }
                server
                    .write(json!({"id":serial,"method":"turn/start","params":params}))
                    .await?;
                order.sent(output).await?;
                let reply = server.reply(serial).await?;
                serial += 1;
                if let Some(error) = reply.get("error") {
                    emit(
                        output,
                        Event::TurnFinished {
                            outcome: failed(error),
                        },
                    )
                    .await?;
                    continue;
                }
                // A turn that Codex refused has read no note.
                shared.delivered(note);
                let id = field(&reply["result"]["turn"], "id")?.to_owned();
                active = Some(Turn {
                    id,
                    interrupt: None,
                    requests: Requests::default(),
                });
                emit(
                    output,
                    Event::TurnStarted {
                        session: thread.id.clone(),
                        model: thread.model.clone(),
                        cwd: thread.cwd.clone(),
                    },
                )
                .await?;
            }
            Incoming::Command(Order {
                command: Command::Interrupt,
                ..
            }) => {
                let Some(turn) = &mut active else {
                    *shared.stop.lock().expect("stop deadline") = None;
                    continue;
                };
                if turn.interrupt.is_none() {
                    let params = json!({"threadId": thread.id, "turnId": turn.id});
                    server
                        .write(json!({"id":serial, "method":"turn/interrupt", "params":params}))
                        .await?;
                    turn.interrupt = Some(serial);
                    serial += 1;
                    emit(output, Event::Sent(Command::Interrupt)).await?;
                }
            }
            Incoming::Command(Order {
                command: Command::Answer { request, decision },
                ..
            }) => {
                if let Some(turn) = &mut active
                    && turn.interrupt.is_none()
                    && let Some(reply) = turn.requests.answer(&request, &decision)
                {
                    server.write(reply).await?;
                    emit(output, Event::Sent(Command::Answer { request, decision })).await?;
                }
            }
            Incoming::Line(line) => {
                let message: Value = serde_json::from_str(&line)?;
                let Some(method) = message["method"].as_str() else {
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
                    "turn/completed" if params["turn"]["id"] == turn.id => {
                        let outcome = match params["turn"]["status"].as_str() {
                            Some("completed") => Outcome::Completed,
                            Some("interrupted") => Outcome::Interrupted,
                            _ => failed(&params["turn"]["error"]),
                        };
                        if turn.interrupt.is_some() {
                            *shared.stop.lock().expect("stop deadline") = None;
                        }
                        // Nothing can answer these any more.
                        for event in turn.requests.withdraw_all() {
                            emit(output, event).await?;
                        }
                        active = None;
                        items.clear();
                        for spent in meters.take() {
                            tell(output, Update::Spent(spent)).await?;
                        }
                        emit(output, Event::TurnFinished { outcome }).await?;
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
    Ok(())
}

struct Turn {
    id: String,
    interrupt: Option<u64>,
    requests: Requests,
}

struct Server<'a> {
    stdin: Async<ChildStdin>,
    reader: Reader,
    exited: &'a Cell<bool>,
}

impl Server<'_> {
    async fn connect(
        &mut self,
        launch: &CodexLaunch,
        rules: &Rules,
        output: &Sender<Update>,
    ) -> io::Result<SessionInfo> {
        self.write(json!({"method":"initialize","id":0,"params":{
            "clientInfo":{"name":"globe","title":"Globe","version":env!("CARGO_PKG_VERSION")}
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
        let mut params = json!({
            "cwd":cwd,"sandbox":rules.sandbox,"approvalPolicy":rules.approval,"approvalsReviewer":rules.reviewer,
            "config":{"projects":untrusted(&launch.cwd)}
        });
        if let Some(told) = &launch.told {
            params["developerInstructions"] = json!(told);
        }
        if let Some(model) = &launch.settings.model {
            params["model"] = json!(model);
        }
        if let Some(provider) = &launch.backend {
            params["modelProvider"] = json!(provider);
        }
        if let Some(tools) = &launch.kit.tools {
            let env: std::collections::HashMap<_, _> = tools.env.iter().cloned().collect();
            params["config"]["mcp_servers"] = json!({"globe":{
                "command":tools.program, "args":tools.args, "env":env,
                "default_tools_approval_mode":"approve"
            }});
        }
        if launch.kit.delegates {
            // `features.multi_agent` leaves its sub-agent tools in place.
            params["config"]["agents"] = json!({"enabled":false});
        }
        let method = if let Some(id) = &launch.resume {
            params["threadId"] = json!(id);
            params["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            "thread/start"
        };
        self.write(json!({"method":method,"id":1,"params":params}))
            .await?;
        let reply = self.reply(1).await?;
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
        if launch.resume.as_ref().is_some_and(|saved| saved != &id)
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
        if result["sandbox"]["type"] != rules.policy["type"]
            || result["approvalPolicy"] != rules.approval
            || result["approvalsReviewer"] != rules.reviewer
        {
            return Err(Error::other(
                "Codex did not apply the permissions chosen for this thread.",
            ));
        }
        Ok(SessionInfo {
            id,
            model: model.to_owned(),
            cwd: cwd.to_owned(),
        })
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

    // A prompt remains queued until Codex accepts the thread configuration.
    // The process supervisor still handles Stop while a reply is pending.
    async fn reply(&mut self, id: u64) -> io::Result<Value> {
        let read = async {
            while let Some(Incoming::Line(line)) = self.reader.next(None, self.exited).await? {
                let message: Value = serde_json::from_str(&line)?;
                if let Some(method) = message["method"].as_str() {
                    if let Some(request) = message.get("id") {
                        self.write(requests::reject(request, method)).await?;
                    }
                } else if message["id"] == id {
                    return Ok(message);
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

fn failed(error: &Value) -> Outcome {
    let message = error["message"]
        .as_str()
        .unwrap_or("Codex could not finish this turn.");
    Outcome::Failed {
        errors: vec![message.to_owned()],
    }
}
