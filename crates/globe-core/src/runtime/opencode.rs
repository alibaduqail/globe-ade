//! OpenCode 2's native server protocol. An ordinary `opencode acp` command still uses ACP.
mod forms;
mod http;
mod turn;

use super::{Order, Protocol, Update, acp, emit, launch};
use crate::{
    claude::Image,
    goals::{Command as GoalCommand, Goal, Status, Support, valid_objective},
    session::{BlockContent, BlockId, Command, Event, Outcome, SessionId},
};
use async_channel::{Receiver, Sender};
use async_io::Async;
use futures_lite::{
    future::FutureExt,
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
};
use http::{Client, bounded};
use rustix::process::{Pid, getpgid};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{self, Error},
    path::Path,
    process::{ChildStdout, Command as Process},
    sync::Mutex,
    time::Instant,
};
use zeroize::Zeroizing;

pub const ARGUMENTS: &[&str] = &["serve", "--hostname=127.0.0.1", "--port=0"];

pub fn selected(executable: &Path, args: &[String]) -> bool {
    executable.file_name().is_some_and(|n| n == "opencode") && args == ARGUMENTS
}

pub(super) struct Launch {
    pub(super) agent: acp::Launch,
    password: Zeroizing<String>,
}

impl Launch {
    pub(super) fn new(agent: acp::Launch) -> Self {
        let password = Zeroizing::new(uuid::Uuid::new_v4().simple().to_string());
        Self { agent, password }
    }

    pub(super) fn configure(&self, process: &mut Process) -> io::Result<()> {
        self.agent.configure(process)?;
        if self
            .agent
            .settings
            .bridge
            .as_ref()
            .is_some_and(super::Bridge::board)
        {
            return Err(Error::other(
                "OpenCode 2 cannot participate in a message board.",
            ));
        }
        process
            .env("OPENCODE_PASSWORD", self.password.as_str())
            .env(
                "OPENCODE_CONFIG_CONTENT",
                r#"{"compaction":{"background":false}}"#,
            );
        Ok(())
    }

    async fn connect(
        &self,
        reader: &mut BufReader<Async<ChildStdout>>,
        pid: u32,
    ) -> io::Result<Client> {
        let mut logged = 0;
        let mut line = Vec::new();
        let client = loop {
            line.clear();
            let n = (&mut *reader)
                .take(8192)
                .read_until(b'\n', &mut line)
                .await?;
            logged += n;
            if n == 0 || logged > 64 * 1024 || line.last() != Some(&b'\n') {
                return Err(Error::other("OpenCode did not announce its local server."));
            }
            if let Some(client) =
                Client::from_announcement(&String::from_utf8_lossy(&line), &self.password)
            {
                break client;
            }
        };
        let info = client.call("GET", "/api/info", None).await?;
        let own_group = info["pid"]
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .filter(|value| *value > 0)
            .and_then(Pid::from_raw)
            .is_some_and(|reported| {
                reported.as_raw_pid() as u32 == pid
                    || getpgid(Some(reported)).is_ok_and(|group| group.as_raw_pid() as u32 == pid)
            });
        if !own_group {
            return Err(Error::other(
                "OpenCode reported a different server process.",
            ));
        }
        if !info["version"].as_str().is_some_and(supported) {
            return Err(Error::other(
                "This preset requires OpenCode 2.2.5 or later.",
            ));
        }
        Ok(client)
    }
}

fn supported(version: &str) -> bool {
    let core = version
        .split('+')
        .next()
        .unwrap_or_default()
        .trim_start_matches('v');
    let mut parts = core.split('.');
    let mut number = || parts.next().and_then(|n| n.parse::<u64>().ok());
    matches!((number(),number(),number()),(Some(2),Some(minor),Some(patch)) if (minor,patch)>=(2,5))
        && parts.next().is_none()
}

pub(super) async fn probe(
    executable: &Path,
    config: acp::Launch,
    check: acp::Check,
) -> io::Result<acp::Report> {
    if matches!(check, acp::Check::SignIn(_)) {
        return Err(Error::other("Sign in using the OpenCode CLI."));
    }
    let cwd = config.cwd.clone();
    let protocol = Protocol::OpenCode(Launch::new(config));
    let (mut child, _) = launch(executable, &cwd, &protocol, || false)?;
    let Protocol::OpenCode(server) = protocol else {
        unreachable!()
    };
    let (_stdin, stdout) = child.channels()?;
    let client = bounded(server.connect(&mut BufReader::new(stdout), child.0.id())).await?;
    let mut report = acp::Report {
        auth: acp::Auth::Unknown,
        methods: Vec::new(),
        images: true,
        resume: true,
        models: None,
    };
    if matches!(check, acp::Check::Models) {
        let models = client.call("GET", "/api/model", None).await?;
        let mut ids = Vec::new();
        let mut partial = false;
        for model in models["data"].as_array().ok_or_else(invalid)? {
            let Some(id) = model_id(model) else {
                partial = true;
                continue;
            };
            if ids.len() >= acp::AcpModels::LIMIT {
                partial = true;
                break;
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        report.models = Some(acp::AcpModels {
            ids,
            partial,
            plan: false,
        });
    }
    Ok(report)
}

fn model_id(model: &Value) -> Option<String> {
    let id = format!(
        "{}/{}",
        model["providerID"].as_str()?,
        model["id"].as_str()?
    );
    acp::AcpModels::valid_id(&id).then_some(id)
}

fn invalid() -> Error {
    Error::other("OpenCode returned an invalid session or goal.")
}

fn identifier<'a>(value: &'a Value, prefix: &str) -> io::Result<&'a str> {
    value
        .as_str()
        .filter(|s| {
            s.len() <= 256
                && s.starts_with(prefix)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .ok_or_else(invalid)
}

fn goal(data: &Value) -> io::Result<Option<Goal>> {
    if data.is_null() {
        return Ok(None);
    }
    let status = match data["status"].as_str() {
        Some("active") => Status::Active,
        Some("paused") => Status::Paused,
        Some("complete") => Status::Complete,
        _ => return Err(invalid()),
    };
    let objective = data["objective"]
        .as_str()
        .filter(|s| valid_objective(s))
        .ok_or_else(invalid)?;
    Ok(Some(Goal {
        objective: objective.trim().to_owned(),
        status,
        checks: Some(data["rounds"].as_u64().ok_or_else(invalid)?),
        last_check: data["reason"]
            .as_str()
            .map(|s| s.chars().take(4096).collect()),
        created_at: None,
        tokens_used: None,
        token_budget: None,
        time_used_seconds: None,
    }))
}

struct Session<'a> {
    client: Client,
    id: SessionId,
    cwd: String,
    directory: String,
    model: String,
    output: &'a Sender<Update>,
    goal: Option<Goal>,
    goal_known: bool,
    next_block: u64,
    next_request: u64,
}

impl<'a> Session<'a> {
    async fn open(
        client: Client,
        agent: acp::Launch,
        output: &'a Sender<Update>,
    ) -> io::Result<Self> {
        let cwd = agent.cwd.to_str().ok_or_else(invalid)?.to_owned();
        let directory = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("location[directory]", &cwd)
            .finish();
        let mut permissions = vec![json!({"action":"*","resource":"*","effect":"ask"})];
        for action in ["automation_*", "browser", "t3-code-*", "t3u-*"] {
            permissions.push(json!({"action":action,"resource":"*","effect":"deny"}));
        }
        let model = agent
            .settings
            .model
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|slug| {
                let (provider, id) = slug
                    .split_once('/')
                    .filter(|(p, m)| !p.is_empty() && !m.is_empty())
                    .ok_or_else(|| {
                        Error::other("OpenCode 2 models must use provider/model format.")
                    })?;
                Ok::<_, Error>(json!({"providerID":provider,"id":id}))
            })
            .transpose()?;
        let data = if let Some(resume) = &agent.resume {
            let stored = json!(resume);
            let id = identifier(&stored, "ses_")?;
            let path = format!("/api/session/{id}");
            let saved = client.call("GET", &path, None).await?;
            let data = &saved["data"];
            // macOS may report /private/tmp for a checked project opened through /tmp.
            let directory_matches = data["location"]["directory"]
                .as_str()
                .is_some_and(|stored| {
                    stored == cwd
                        || agent
                            .cwd
                            .canonicalize()
                            .is_ok_and(|real| real == Path::new(stored))
                });
            if data["id"] != id || !directory_matches || !data["parentID"].is_null() {
                return Err(Error::other(
                    "The OpenCode session belongs to a different workspace.",
                ));
            }
            client
                .call("PATCH", &path, Some(json!({"permissions":permissions})))
                .await?;
            if let Some(model) = &model {
                client
                    .call(
                        "POST",
                        &format!("{path}/model"),
                        Some(json!({"model":model})),
                    )
                    .await?;
            }
            saved
        } else {
            let mut body =
                json!({"title":"Globe ADE","location":{"directory":cwd},"permissions":permissions});
            if let Some(model) = &model {
                body["model"] = model.clone();
            }
            client.call("POST", "/api/session", Some(body)).await?
        };
        let id = SessionId::new(identifier(&data["data"]["id"], "ses_")?);
        let model = model_id(model.as_ref().unwrap_or(&data["data"]["model"]))
            .unwrap_or_else(|| "OpenCode".into());
        Ok(Self {
            client,
            id,
            cwd,
            directory,
            model,
            output,
            goal: None,
            goal_known: false,
            next_block: agent.next_block,
            next_request: agent.next_request,
        })
    }

    fn path(&self, route: &str) -> String {
        format!("/api/session/{}/{route}", self.id.as_str())
    }

    async fn verify_command(&self) -> io::Result<()> {
        let inventory = self
            .client
            .call("GET", &format!("/api/command?{}", self.directory), None)
            .await?;
        if inventory["data"]
            .as_array()
            .is_none_or(|items| !items.iter().any(|entry| entry["name"] == "goal"))
        {
            return Err(Error::other(
                "This OpenCode installation does not offer /goal.",
            ));
        }
        Ok(())
    }

    async fn changed(&mut self, current: Option<Goal>) -> io::Result<()> {
        if !self.goal_known || current != self.goal {
            self.goal_known = true;
            self.goal = current;
            emit(self.output, Event::GoalChanged(self.goal.clone())).await?;
        }
        Ok(())
    }

    async fn refresh(&mut self) -> io::Result<()> {
        let info = self
            .client
            .call(
                "POST",
                &format!("/api/rpc/opencode.goal/get?{}", self.directory),
                Some(json!({"input":{"sessionID":self.id}})),
            )
            .await?;
        self.changed(goal(info.get("output").ok_or_else(invalid)?)?)
            .await
    }

    async fn control(&mut self, text: &str) -> io::Result<()> {
        bounded(self.client.dispatch(
            "POST",
            &self.path("command"),
            Some(json!({"name":"goal","text":text})),
            true,
        ))
        .await?;
        self.refresh().await
    }

    fn block(&mut self) -> BlockId {
        let block = BlockId::new(self.next_block);
        self.next_block += 1;
        block
    }

    async fn prompt(
        &mut self,
        order: &Order,
        input: &Receiver<Box<Order>>,
        stop: &Mutex<Option<Instant>>,
    ) -> io::Result<()> {
        let Command::Prompt(text) = &order.command else {
            return Ok(());
        };
        let command = GoalCommand::parse(text, !order.pictures.is_empty())
            .map(|c| Support::OpenCode.command(c))
            .transpose()
            .map_err(Error::other)?;
        if command.is_some_and(|c| c != GoalCommand::Show) {
            self.verify_command().await?;
        }
        let mut files = Vec::new();
        for file in order.image_paths()? {
            let Image::Base64 { media_type, data } = Image::read(&file)?;
            files.push(json!({"uri":format!("data:{media_type};base64,{data}")}));
        }
        if stop.lock().expect("stop deadline").is_some() {
            return Err(Error::other("Stopped before sending the prompt."));
        }
        let outgoing = order.for_provider()?;
        order.sent(self.output).await?;
        emit(
            self.output,
            Event::TurnStarted {
                session: self.id.clone(),
                model: self.model.clone(),
                cwd: self.cwd.clone(),
            },
        )
        .await?;
        let outcome = match command {
            Some(GoalCommand::Show) => {
                self.refresh().await?;
                let text = self
                    .goal
                    .as_ref()
                    .map(|g| format!("Goal {}: {}", g.status.label(), g.objective))
                    .unwrap_or_else(|| "No goal is set.".into());
                emit(
                    self.output,
                    Event::BlockCompleted {
                        block: self.block(),
                        content: BlockContent::Text(text),
                        aborted: false,
                    },
                )
                .await?;
                Outcome::Completed
            }
            Some(GoalCommand::Pause | GoalCommand::Clear) => {
                self.control(if command == Some(GoalCommand::Clear) {
                    "clear"
                } else {
                    "pause"
                })
                .await?;
                Outcome::Completed
            }
            Some(GoalCommand::Set(objective)) => {
                self.execute(
                    "command",
                    json!({"name":"goal","text":objective}),
                    input,
                    stop,
                )
                .await?
            }
            Some(GoalCommand::Resume) => {
                self.execute(
                    "command",
                    json!({"name":"goal","text":"resume"}),
                    input,
                    stop,
                )
                .await?
            }
            None => {
                let Command::Prompt(text) = outgoing.as_ref() else {
                    return Err(invalid());
                };
                self.execute("prompt", json!({"text":text,"files":files}), input, stop)
                    .await?
            }
        };
        emit(self.output, Event::TurnFinished { outcome }).await
    }
}

pub(super) async fn exchange(
    stdout: Async<ChildStdout>,
    launch: Launch,
    pid: u32,
    input: &Receiver<Box<Order>>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
    exited: &Cell<bool>,
) -> io::Result<()> {
    emit(output, Event::ProcessStarted).await?;
    let mut reader = BufReader::new(stdout);
    let client = bounded(launch.connect(&mut reader, pid)).await?;
    let resumed = launch.agent.resume.is_some();
    let mut session = match Session::open(client, launch.agent, output).await {
        Ok(session) => session,
        Err(e) => {
            if resumed {
                emit(output, Event::ResumeFailed).await?;
            }
            return Err(e);
        }
    };
    if resumed {
        // A restart can pause a goal without sending an event to the new process.
        let _ = session.refresh().await;
    }
    let pump = async {
        while !exited.get() {
            let Ok(order) = input.recv().await else { break };
            match order.command {
                Command::Steer { .. } => {
                    order
                        .reject_steer(output, "OpenCode requires a new turn for this message.")
                        .await?
                }
                Command::Prompt(_) => session.prompt(&order, input, stop).await?,
                Command::Interrupt => {
                    *stop.lock().expect("stop deadline") = None;
                    emit(output, Event::Stopped).await?;
                }
                Command::Answer { .. } => {}
            }
        }
        Ok(())
    };
    pump.or(async {
        let mut buf = [0; 4096];
        while reader.read(&mut buf).await? > 0 {
            futures_lite::future::yield_now().await;
        }
        Ok(())
    })
    .await
}
