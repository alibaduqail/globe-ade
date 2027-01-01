//! One agent process per live session. A single worker orders the host's
//! writes and the CLI's replies. Only the caller applies events to its Session.

use std::cell::Cell;
use std::collections::HashSet;
use std::future::poll_fn;
use std::io::{self, Error, ErrorKind};
use std::os::unix::process::CommandExt;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command as Process, Stdio};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender, TrySendError, bounded};
use async_io::{Async, Timer};
use futures_lite::future::{FutureExt, yield_now};
use futures_lite::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use rustix::io::ioctl_fionread;
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, WaitIdStatus, kill_process_group, waitid,
};
use serde::{Deserialize, Serialize};

use crate::claude::{self, Decoder, Image};
use crate::git::Checked;
use crate::instructions;
use crate::login_shell;
use crate::policy::{self, Driver};
use crate::session::{Command, Event, Picture, RequestExpiry, Session, SessionId, Task, TaskId};
use crate::usage::{Limits, Spent};

pub mod acp;
pub mod acp_form;
pub mod codex;
pub mod opencode;
mod pi;
pub use pi::PI_RPC_ARGS;
pub mod repositories;
pub mod servers;
pub mod suggestions;
mod workflows;
pub use workflows::WorkflowReceipt;

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const LINE_LIMIT: u64 = 16 * 1024 * 1024;

/// A CLI that writes this line makes its worker panic, in any protocol.
#[cfg(feature = "test-support")]
pub const PANIC: &str = "panic";

/// Where Globe installs and signs in agents. An error that names it gets a button
/// that goes there. The CLIs' own words name a command for a terminal.
pub const ACCOUNTS: &str = "Settings → Accounts";

pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

#[derive(Debug)]
pub enum Update {
    Event(Event),
    Error(String),
    /// This exact provider turn now accepts in-flight input.
    SteerReady(String),
    /// No receipt for an offered follow-up. Never retry it automatically.
    SteerRejected {
        turn: String,
        reason: String,
        uncertain: bool,
    },
    /// The latest prediction for the current prompt. Never part of the transcript.
    Suggestion(Option<String>),
    /// What one model used in the turn that ends now.
    Spent(Spent),
    /// How much of the user's plan is used. It is about the account, not about
    /// this agent.
    Limits(Limits),
    /// The provider's name for the newest place that a session can go on from.
    Reached(String),
}

/// A session of the provider that an agent goes on with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resume {
    pub session: SessionId,
    /// Goes on after this place only, in a session of its own. The other one stays
    /// as it is. Only Claude Code can do this.
    pub from: Option<String>,
    /// The conversation began in another copy of the project, whose files it names.
    pub moved: bool,
}

impl From<SessionId> for Resume {
    fn from(session: SessionId) -> Self {
        Self {
            session,
            from: None,
            moved: false,
        }
    }
}

/// What an agent has to know when its conversation began in another copy. Otherwise it
/// may go on in there.
fn other_copy(cwd: &Path) -> String {
    format!(
        "This conversation began in another copy of this project, and earlier messages can name files there by their full path. That copy belongs to another conversation: don't change or run anything in it. You work in {}. Use that path, or relative ones.",
        cwd.display()
    )
}

/// What the agent may do without asking the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permissions {
    /// The agent writes a plan and changes nothing until the user agrees to it.
    /// Then it goes on as on `Manual`. Only Claude Code has this.
    Plan,
    /// The user answers each request.
    #[default]
    Manual,
    /// As on `Manual`, but the agent changes files in its folder without a question.
    Edits,
    /// The provider's own reviewer answers in place of the user.
    Auto,
    /// Nothing is asked, and Codex runs without its sandbox.
    Bypass,
}

impl Permissions {
    /// Codex has no such choice, and a thread must not look as if it did.
    pub fn only_claude(self) -> bool {
        matches!(self, Self::Plan)
    }
}

/// What Claude Code gets of what the user has set up for it. It never gets what a
/// project brings. Codex is started without such a choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Own {
    #[default]
    Nothing,
    /// Skills, commands, agents and `CLAUDE.md`. They are text, so none of them
    /// starts anything by itself.
    Skills,
    /// Hooks and MCP servers too. Those are programs, which start with each agent.
    All,
}

/// T3 interaction mode is independent of the authority granted to an agent.
/// Codex receives it on every turn, even on resume. Claude uses its native plan mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InteractionMode {
    #[default]
    Default,
    Plan,
}

/// What the user picked for an agent, passed on every launch. Without a model
/// or an effort, the CLI's own setting applies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permissions: Permissions,
    #[serde(default)]
    pub interaction: InteractionMode,
    /// The user lets this project's `CLAUDE.md` or `AGENTS.md` instruct its agents.
    /// Codex takes them only as a thread starts.
    pub instructions: bool,
    /// For Claude Code only.
    pub own: Own,
    /// Where Globe keeps what the user pasted for this thread as a file. Claude Code
    /// reads it without a question, and Codex reads everything anyway.
    #[serde(default)]
    pub pasted: Option<PathBuf>,
    /// Only the host can supply an agent's short-lived access to its own tasks.
    #[serde(skip)]
    pub bridge: Option<Bridge>,
    /// Native profile settings, supplied only by the host when a session starts.
    #[serde(skip)]
    pub tools: Option<Arc<servers::Effective>>,
    #[serde(skip)]
    pub credentials: Option<Arc<crate::credentials::Access>>,
    #[serde(skip)]
    pub repositories: repositories::Roots,
    /// A local ACP agent's own XDG folders, supplied only by the host.
    #[serde(skip)]
    pub config_home: Option<PathBuf>,
    /// Negotiated once per CLI process, never accepted from a remote client.
    #[serde(skip)]
    pub prompt_suggestions: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Bridge {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl Bridge {
    fn board(&self) -> bool {
        self.env.iter().any(|(name, _)| name == "GLOBE_BOARD")
    }

    fn server(&self) -> io::Result<serde_json::Value> {
        let program = self.command.to_str().ok_or_else(|| {
            Error::other("Globe requires a UTF-8 executable path for agent tools.")
        })?;
        let env: std::collections::BTreeMap<_, _> = self.env.iter().map(|(k, v)| (k, v)).collect();
        Ok(serde_json::json!({"command":program, "args":self.args, "env":env}))
    }
}

impl std::fmt::Debug for Bridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bridge").finish_non_exhaustive()
    }
}

struct CodexLaunch {
    resume: Option<SessionId>,
    goal: Option<crate::goals::Goal>,
    backend: Option<String>,
    settings: Settings,
    cwd: PathBuf,
    next_block: u64,
    /// The project's instructions, read as the agent starts.
    told: Option<String>,
}

enum Protocol {
    Claude {
        decoder: Box<Decoder>,
        workflows: Receiver<workflows::Request>,
        settings: Settings,
        resume: Option<Resume>,
    },
    Codex(CodexLaunch),
    OpenCode(opencode::Launch),
    Acp(acp::Launch),
    Pi {
        launch: acp::Launch,
        probe: bool,
    },
}

/// Registers the agent on its worker thread before any provider traffic.
/// On failure the worker reaps the process without sending the prompt.
pub type Started = Box<dyn FnOnce(u32) -> io::Result<()> + Send>;

pub enum HistoricalMessage {
    User(String),
    Assistant(String),
}

pub enum Preamble {
    Brief(String),
    History(Vec<HistoricalMessage>),
}

impl std::fmt::Display for Preamble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Brief(brief) => f.write_str(brief),
            Self::History(messages) => messages.iter().try_for_each(|message| match message {
                HistoricalMessage::User(text) | HistoricalMessage::Assistant(text) => {
                    f.write_str(text)
                }
            }),
        }
    }
}

/// A command on its way to an agent.
pub struct Order {
    pub command: Command,
    pub suggestions: Option<suggestions::Access>,
    /// Private role and project context for this prompt, separate from the visible message.
    pub preamble: Option<Preamble>,
    /// What a prompt shows. The files are in `folder`.
    pub pictures: Vec<Picture>,
    pub folder: PathBuf,
}

impl From<Command> for Order {
    fn from(command: Command) -> Self {
        Self {
            command,
            suggestions: None,
            preamble: None,
            pictures: Vec::new(),
            folder: PathBuf::new(),
        }
    }
}

impl Order {
    fn for_provider(&self) -> io::Result<std::borrow::Cow<'_, Command>> {
        self.with_context(self.preamble.as_ref())
    }

    fn with_context(
        &self,
        context: Option<&Preamble>,
    ) -> io::Result<std::borrow::Cow<'_, Command>> {
        use std::borrow::Cow;
        let text = match &self.command {
            Command::Prompt(text) | Command::Steer { text, .. } => text,
            _ => return Ok(Cow::Borrowed(&self.command)),
        };
        if self.pictures.iter().any(|p| p.document.is_some())
            && crate::session::attachments::Budget::stored(&self.pictures, &self.folder).is_none()
        {
            return Err(Error::other(
                "Check the attachments. Send up to 100 files, including 10 pictures, totaling at most 30 MiB.",
            ));
        }
        let mut prompt = match context {
            Some(context) => Cow::Owned(format!("{context}\n\n{text}")),
            None => Cow::Borrowed(text),
        };
        for file in self.pictures.iter().filter(|p| p.document.is_some()) {
            let reference = file.document_reference(&self.folder).ok_or_else(|| {
                Error::other(
                    "An attached file is missing or changed. Remove it and attach it again.",
                )
            })?;
            let text = prompt.to_mut();
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&reference);
        }
        Ok(match prompt {
            Cow::Borrowed(_) => Cow::Borrowed(&self.command),
            Cow::Owned(text) => Cow::Owned(match &self.command {
                Command::Steer { turn, .. } => Command::Steer {
                    turn: turn.clone(),
                    text,
                },
                _ => Command::Prompt(text),
            }),
        })
    }

    fn has_images(&self) -> bool {
        self.pictures.iter().any(|p| p.document.is_none())
    }

    async fn reject_steer(
        &self,
        output: &Sender<Update>,
        reason: impl Into<String>,
    ) -> io::Result<()> {
        self.steer_failed(output, reason.into(), false).await
    }

    async fn unconfirmed_steer(
        &self,
        output: &Sender<Update>,
        reason: impl Into<String>,
    ) -> io::Result<()> {
        self.steer_failed(output, reason.into(), true).await
    }

    async fn steer_failed(
        &self,
        output: &Sender<Update>,
        reason: String,
        uncertain: bool,
    ) -> io::Result<()> {
        if let Command::Steer { turn, .. } = &self.command {
            tell(
                output,
                Update::SteerRejected {
                    turn: turn.clone(),
                    reason,
                    uncertain,
                },
            )
            .await?;
        }
        Ok(())
    }

    /// Where the pictures are, if all of them are there. One that is gone would
    /// leave the agent to guess what the words are about.
    fn image_paths(&self) -> io::Result<Vec<PathBuf>> {
        let paths = self
            .pictures
            .iter()
            .filter(|p| p.document.is_none())
            .map(|picture| {
                let path = picture.path(&self.folder);
                path.filter(|path| path.symlink_metadata().is_ok_and(|m| m.is_file()))
                    .ok_or_else(|| Error::new(ErrorKind::NotFound, PICTURE_GONE))
            });
        paths.collect()
    }

    /// Confirms that the agent has all of it.
    async fn sent(&self, output: &Sender<Update>) -> io::Result<()> {
        if !self.pictures.is_empty() {
            let pictures = self.pictures.clone();
            emit(output, Event::Attached { pictures }).await?;
        }
        emit(output, Event::Sent(self.command.clone())).await
    }
}

const PICTURE_GONE: &str = "The file of a picture in this message is gone, so the message wasn’t \
    sent. Remove the picture, then send the message again.";

pub struct Runtime {
    workflows: Option<Sender<workflows::Request>>,
    acp: Option<Arc<acp::Session>>,
    commands: Sender<Box<Order>>,
    stop: Arc<Mutex<Option<Instant>>>,
    worker: Option<JoinHandle<()>>,
}

impl Runtime {
    pub fn acp_commands(&self) -> Option<Arc<acp::Commands>> {
        self.acp.as_ref().map(|session| session.commands())
    }

    pub fn acp_images(&self) -> Option<bool> {
        self.acp.as_ref()?.images.get().copied()
    }

    /// Queues a command without waiting for the CLI. Event::Sent confirms
    /// the entire line reached the pipe.
    pub fn send(&self, order: impl Into<Order>) -> Result<(), String> {
        let order = order.into();
        // Arm Stop when queued, even if the worker is waiting on a full update channel.
        let deadline =
            (order.command == Command::Interrupt).then(|| self.stop.lock().expect("stop deadline"));
        self.commands
            .try_send(Box::new(order))
            .map_err(|err| match err {
                TrySendError::Closed(_) => "The agent has stopped. Try sending again.",
                TrySendError::Full(_) => "The agent is busy. Try again in a moment.",
            })?;
        if let Some(mut deadline) = deadline {
            deadline.get_or_insert_with(|| Instant::now() + STOP_TIMEOUT);
        }
        Ok(())
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.commands.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Starts Claude in `cwd`. `resume` continues that Claude session, while Globe
/// keeps its own transcript.
pub fn start_claude(
    executable: PathBuf,
    cwd: Checked,
    session: &Session,
    resume: Option<Resume>,
    settings: Settings,
    started: Started,
) -> (Runtime, Receiver<Update>) {
    let (send, workflows) = bounded(8);
    let (mut runtime, updates) = spawn(
        executable,
        cwd.into_path(),
        Protocol::Claude {
            decoder: Box::new(Decoder::continuing(session)),
            workflows,
            settings,
            resume,
        },
        started,
    );
    runtime.workflows = Some(send);
    (runtime, updates)
}

pub fn start_codex(
    executable: PathBuf,
    cwd: Checked,
    session: &Session,
    resume: Option<SessionId>,
    backend: Option<String>,
    settings: Settings,
    started: Started,
) -> (Runtime, Receiver<Update>) {
    let cwd = cwd.into_path();
    let launch = CodexLaunch {
        goal: resume
            .as_ref()
            .filter(|id| session.info().is_some_and(|info| info.id == **id))
            .and_then(|_| session.goal().cloned()),
        resume,
        backend,
        settings,
        cwd: cwd.clone(),
        next_block: session.next_block_number(),
        told: None,
    };
    spawn(executable, cwd, Protocol::Codex(launch), started)
}

/// Start a configured local agent. The Pi preset uses Pi RPC. Other commands use ACP v1.
pub fn start_acp(
    executable: PathBuf,
    args: Vec<String>,
    cwd: Checked,
    session: &Session,
    resume: Option<SessionId>,
    settings: Settings,
    started: Started,
) -> (Runtime, Receiver<Update>) {
    let cwd = cwd.into_path();
    let launch = acp::Launch {
        session: Default::default(),
        policy: acp::SessionPolicy::for_command(&executable, &args),
        args,
        cwd: cwd.clone(),
        resume,
        settings,
        next_block: session.next_block_number(),
        next_request: session.event_count(),
    };
    let protocol = if pi::selected(&launch.args) {
        Protocol::Pi {
            launch,
            probe: false,
        }
    } else if opencode::selected(&executable, &launch.args) {
        Protocol::OpenCode(opencode::Launch::new(launch))
    } else {
        Protocol::Acp(launch)
    };
    spawn(executable, cwd, protocol, started)
}

fn spawn(
    executable: PathBuf,
    cwd: PathBuf,
    protocol: Protocol,
    started: Started,
) -> (Runtime, Receiver<Update>) {
    let name = match &protocol {
        Protocol::Claude { .. } => "Claude Code",
        Protocol::Codex(_) => "Codex",
        Protocol::Acp(_) => "ACP agent",
        Protocol::OpenCode(_) => "OpenCode 2",
        Protocol::Pi { .. } => "Pi",
    };
    let (commands, input) = bounded(8);
    let acp = match &protocol {
        Protocol::Acp(launch) => Some(launch.session.clone()),
        _ => None,
    };
    let (output, updates) = bounded(1024);
    let shutdown = commands.clone();
    let stop = Arc::new(Mutex::new(None));
    let deadline = stop.clone();
    let worker_output = output.clone();
    let worker = thread::Builder::new().name(name.into()).spawn(move || {
        let output = worker_output;
        let cancelled = shutdown.closed().or(output.closed());
        let run = run(
            &executable,
            &cwd,
            name,
            protocol,
            started,
            &input,
            &output,
            &deadline,
        );
        // A panic ends the CLI on its way out of `run`. Without a last word the
        // thread would wait for this agent until Globe restarts.
        let run = async {
            if AssertUnwindSafe(run).catch_unwind().await.is_err() {
                let error = format!("Globe lost track of {name}, so the reply was cut off.");
                let _ = output.send(Update::Error(error)).await;
                let _ = emit(&output, Event::ProcessExited { code: None }).await;
            }
        };
        async_io::block_on(cancelled.or(run));
    });
    let worker = match worker {
        Ok(worker) => Some(worker),
        Err(error) => {
            let _ = output.try_send(Update::Error(format!(
                "Cannot start the {name} worker. {error}"
            )));
            let _ = output.try_send(Update::Event(Event::ProcessExited { code: None }));
            None
        }
    };
    (
        Runtime {
            workflows: None,
            acp,
            commands,
            worker,
            stop,
        },
        updates,
    )
}

#[expect(clippy::too_many_arguments, reason = "one caller, which owns them all")]
async fn run(
    executable: &Path,
    cwd: &Path,
    name: &str,
    protocol: Protocol,
    started: Started,
    input: &Receiver<Box<Order>>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
) {
    let told = match &protocol {
        Protocol::Claude {
            settings, resume, ..
        } => {
            let instructions = settings
                .instructions
                .then(|| instructions::read(cwd, instructions::Reader::Claude));
            let moved = resume.as_ref().is_some_and(|resume| resume.moved);
            let parts = [instructions.flatten(), moved.then(|| other_copy(cwd))];
            let parts: Vec<_> = parts.into_iter().flatten().collect();
            (!parts.is_empty()).then(|| parts.join("\n\n"))
        }
        // Codex keeps them with the thread, and takes no others when it resumes one.
        Protocol::Codex(launch) if launch.settings.instructions && launch.resume.is_none() => {
            instructions::read(cwd, instructions::Reader::Codex)
        }
        _ => None,
    };
    let cancelled =
        || input.is_closed() || output.is_closed() || stop.lock().expect("stop deadline").is_some();
    let result = match launch(executable, cwd, &protocol, cancelled) {
        Ok((agent, _config)) => match started(agent.0.id()) {
            Ok(()) => drive(agent, protocol, told, input, output, stop).await,
            Err(error) => Err(error),
        },
        Err(error)
            if error.kind() == ErrorKind::InvalidData
                && matches!(&protocol, Protocol::Pi { launch, .. } if launch.resume.is_some()) =>
        {
            let _ = emit(output, Event::ResumeFailed).await;
            Err(error)
        }
        Err(error) => Err(Error::other(format!(
            "Cannot start in {}. Check the project folder and CLI installation. {error}",
            cwd.display()
        ))),
    };
    let code =
        match result {
            Ok(status) => {
                let code = status.exit_status();
                if code != Some(0) {
                    let reason = code
                        .map(|n| format!("with code {n}"))
                        .unwrap_or_else(|| "unexpectedly".into());
                    let _ = output.send(Update::Error(format!(
                    "{name} ended {reason}. Send your message again. If this keeps happening, \
                     check your sign-in under {ACCOUNTS}."
                ))).await;
                }
                code
            }
            Err(error) => {
                let _ = output
                    .send(Update::Error(format!("{name} stopped. {error}")))
                    .await;
                None
            }
        };
    let _ = emit(output, Event::ProcessExited { code }).await;
}

fn launch(
    executable: &Path,
    cwd: &Path,
    protocol: &Protocol,
    cancelled: impl Fn() -> bool,
) -> io::Result<(Agent, Option<tempfile::NamedTempFile>)> {
    use crate::credentials::Agent as Provider;
    let mut process = Process::new(executable);
    let policy = policy::current();
    let (driver, permissions) = match protocol {
        Protocol::Claude { settings, .. } => (Some(Driver::ClaudeAgent), settings.permissions),
        Protocol::Codex(launch) => (Some(Driver::Codex), launch.settings.permissions),
        Protocol::OpenCode(server) => {
            policy
                .acp(executable, &server.agent.args)
                .map_err(Error::other)?;
            server.configure(&mut process)?;
            (None, server.agent.settings.permissions)
        }
        Protocol::Acp(launch) | Protocol::Pi { launch, .. } => {
            policy.acp(executable, &launch.args).map_err(Error::other)?;
            launch.configure(&mut process)?;
            (None, launch.settings.permissions)
        }
    };
    policy.check_mode(permissions).map_err(Error::other)?;
    if let Some(driver) = driver {
        policy.prepare(driver, &mut process).map_err(Error::other)?;
    }
    // A nested launch gets only its own bridge through the provider's MCP
    // configuration. Never inherit another host's session or gateway route.
    for name in [
        "GLOBE_SESSION",
        "GLOBE_BOARD",
        servers::StdioRoute::PORT,
        servers::StdioRoute::ROUTE,
        "ORBIT_SESSION",
        "ORBIT_BOARD",
        "ORBIT_MCP_PORT",
        "ORBIT_MCP_ROUTE",
    ] {
        process.env_remove(name);
    }
    process
        .current_dir(cwd)
        .env("PWD", cwd)
        .env("PATH", login_shell::agent_path())
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // CLI diagnostics can contain credentials. Use structured turn errors and exit status.
        .stderr(Stdio::null());
    let (settings, resume) = match protocol {
        Protocol::Acp(_) | Protocol::OpenCode(_) => {
            return process.spawn().map(|child| (Agent(child, None), None));
        }
        Protocol::Pi { launch, probe } => {
            let hook = pi::configure(&mut process, launch, *probe)?;
            return process
                .spawn()
                .map(|child| (Agent(child, None), Some(hook)));
        }
        Protocol::Codex(launch) => {
            let filter = if let Some(access) = &launch.settings.credentials {
                if launch.backend.is_some() {
                    return Err(Error::other(
                        "Custom Codex backends cannot use this credential.",
                    ));
                }
                Some(
                    access
                        .prepare(&mut process, Provider::Codex, cwd, cancelled)
                        .map_err(Error::other)?,
                )
            } else {
                None
            };
            return process
                .args(["app-server", "--listen", "stdio://"])
                .env_remove("CODEX_THREAD_ID")
                .env_remove("CODEX_SESSION_ID")
                .spawn()
                .map(|child| (Agent(child, filter), None));
        }
        Protocol::Claude {
            settings, resume, ..
        } => (settings, resume),
    };
    if let Some(id) = &settings.model {
        if id.is_empty()
            || id.starts_with('-')
            || id.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(Error::new(ErrorKind::InvalidInput, "Invalid Claude model."));
        }
        process.args(["--model", id]);
    }
    if let Some(level) = &settings.effort {
        if !CLAUDE_EFFORTS.contains(&level.as_str()) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Invalid Claude effort.",
            ));
        }
        process.args(["--effort", level]);
    }
    // Always passed, because the user's own settings can name another mode.
    let permission = match settings.interaction {
        InteractionMode::Default => settings.permissions,
        InteractionMode::Plan => Permissions::Plan,
    };
    let mode = match permission {
        Permissions::Plan => "plan",
        Permissions::Manual => "manual",
        Permissions::Edits => "acceptEdits",
        Permissions::Auto => "auto",
        Permissions::Bypass => "bypassPermissions",
    };
    process.args(["--permission-mode", mode]);
    settings.claude_repositories(cwd, &mut process)?;
    let pasted = settings.pasted.as_deref();
    let board = settings.bridge.as_ref().is_some_and(Bridge::board);
    if board {
        process.env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
    }
    process.args(claude::args_with_skills(
        settings.own,
        permission,
        pasted,
        settings.tools.as_ref().map(|tools| &tools.disabled_skills),
        board,
    ));
    process.args([
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
    ]);
    // Do not inherit the identity or messaging channel of a parent CLI.
    for name in [
        "CLAUDECODE",
        "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD",
        "CLAUDE_AGENT_SDK_VERSION",
        "CLAUDE_CODE_CHILD_NOTES_DIR",
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_EXECPATH",
        "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS",
        "CLAUDE_CODE_MESSAGING_SOCKET",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CLAUDE_CODE_SESSION_ATTENDED",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
        "CLAUDE_CODE_TASK_LIST_ID",
        "CLAUDE_EFFORT",
        "CLAUDE_PID",
    ] {
        process.env_remove(name);
    }
    if let Some(Resume { session, from, .. }) = resume {
        for id in [Some(session.as_str()), from.as_deref()]
            .into_iter()
            .flatten()
        {
            if id.is_empty() || id.starts_with('-') || id.chars().any(char::is_whitespace) {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "Invalid saved session ID.",
                ));
            }
        }
        process.args(["--resume", session.as_str()]);
        if let Some(from) = from {
            process.args(["--fork-session", "--resume-session-at", from]);
        }
    }
    let mut servers = settings.mcp_servers(servers::Client::Claude, cwd);
    if let Some(bridge) = &settings.bridge {
        servers.insert("globe".into(), bridge.server()?);
    }
    let config = if !servers.is_empty() {
        // The path can appear in process listings. Its contents cannot.
        let mut config = tempfile::Builder::new()
            .prefix("globe-mcp-")
            .suffix(".json")
            .tempfile()?;
        serde_json::to_writer(&mut config, &serde_json::json!({"mcpServers":servers}))?;
        process.arg("--mcp-config").arg(config.path());
        Some(config)
    } else {
        None
    };
    let filter = settings
        .credentials
        .as_ref()
        .map(|access| access.prepare(&mut process, Provider::Claude, cwd, cancelled))
        .transpose()
        .map_err(Error::other)?;
    Ok((Agent(process.spawn()?, filter), config))
}

struct Agent(Child, Option<crate::credentials::Filter>);

impl Agent {
    fn channels(&mut self) -> io::Result<(Async<ChildStdin>, Async<ChildStdout>)> {
        let stdin = Async::new(self.0.stdin.take().expect("piped stdin"))?;
        let stdout = Async::new(self.0.stdout.take().expect("piped stdout"))?;
        Ok((stdin, stdout))
    }

    fn status(&self) -> io::Result<Option<WaitIdStatus>> {
        // Keep the PID reserved until Drop can stop any remaining tools.
        let id = WaitId::Pid(Pid::from_child(&self.0));
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        Ok(waitid(id, options)?)
    }

    async fn wait_for_exit(&self) -> io::Result<WaitIdStatus> {
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if let Some(exit) = self.status()? {
                return Ok(exit);
            }
            Timer::after(Duration::from_millis(10)).await;
        }
        Err(Error::other("The CLI closed its output without exiting."))
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = kill_process_group(Pid::from_child(&self.0), Signal::KILL);
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn emit(output: &Sender<Update>, event: Event) -> io::Result<()> {
    tell(output, Update::Event(event)).await
}

async fn tell(output: &Sender<Update>, update: Update) -> io::Result<()> {
    let told = output.send(update).await;
    told.map_err(|_| ErrorKind::BrokenPipe.into())
}

async fn write_line(stdin: &mut Async<ChildStdin>, mut line: String) -> io::Result<()> {
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .or(async {
            Timer::after(STOP_TIMEOUT).await;
            Err(Error::new(
                ErrorKind::TimedOut,
                "The CLI stopped reading commands.",
            ))
        })
        .await
}

async fn drive(
    mut child: Agent,
    protocol: Protocol,
    told: Option<String>,
    input: &Receiver<Box<Order>>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
) -> io::Result<WaitIdStatus> {
    let (mut stdin, stdout) = child.channels()?;
    let pid = child.0.id();
    let filter = child.1.take();
    let exited = Cell::new(false);
    let mut traffic = std::pin::pin!(async {
        match protocol {
            Protocol::Claude {
                decoder,
                settings,
                workflows,
                ..
            } => {
                if told.is_some() || settings.prompt_suggestions {
                    write_line(
                        &mut stdin,
                        claude::instruct(told, settings.prompt_suggestions),
                    )
                    .await?;
                }
                exchange(
                    (stdin, Reader::new(stdout).protect(filter)),
                    *decoder,
                    &settings,
                    (input, &workflows),
                    output,
                    stop,
                    &exited,
                )
                .await
            }
            Protocol::Codex(mut launch) => {
                launch.told = told;
                codex::exchange(
                    stdin,
                    Reader::new(stdout).protect(filter),
                    launch,
                    input,
                    output,
                    stop,
                    &exited,
                )
                .await
            }
            Protocol::Acp(launch) => {
                acp::exchange(stdin, stdout, launch, input, output, stop, &exited).await
            }
            Protocol::OpenCode(launch) => {
                opencode::exchange(stdout, launch, pid, input, output, stop, &exited).await
            }
            Protocol::Pi { launch, .. } => {
                pi::exchange(stdin, stdout, launch, input, output, stop, &exited).await
            }
        }
    });

    // Keep checking the process even while an update or a write is blocked.
    let watch = async {
        loop {
            let poll = Instant::now() + Duration::from_millis(250);
            let deadline = *stop.lock().expect("stop deadline");
            Timer::at(deadline.unwrap_or(poll).min(poll)).await;
            if let Some(status) = child.status()? {
                return Ok(Some(status));
            }
            if stop
                .lock()
                .expect("stop deadline")
                .is_some_and(|t| t <= Instant::now())
            {
                return Err(Error::new(
                    ErrorKind::TimedOut,
                    "The CLI did not respond to Stop.",
                ));
            }
        }
    };
    let exit = watch
        .or(async { traffic.as_mut().await.map(|()| None) })
        .await?;
    if let Some(status) = exit {
        // Reap the CLI and stop its descendants before draining the last result.
        drop(child);
        exited.set(true);
        traffic.await?;
        Ok(status)
    } else {
        child.wait_for_exit().await
    }
}

enum Ready {
    Command(Box<Order>),
    Line(usize),
    Exit,
}

enum Incoming {
    Command(Box<Order>),
    Line(String),
}

struct Reader {
    credential: Option<crate::credentials::Filter>,
    stdout: BufReader<Async<ChildStdout>>,
    line: Vec<u8>,
    pending: Option<Ready>,
    backlog: u64,
    drain_before_prompt: bool,
    eof: bool,
}

impl Reader {
    fn new(stdout: Async<ChildStdout>) -> Self {
        Self {
            credential: None,
            stdout: BufReader::new(stdout),
            line: Vec::new(),
            pending: None,
            backlog: 0,
            drain_before_prompt: false,
            eof: false,
        }
    }

    fn protect(mut self, filter: Option<crate::credentials::Filter>) -> Self {
        self.credential = filter;
        self
    }

    async fn next(
        &mut self,
        input: Option<&Receiver<Box<Order>>>,
        exited: &Cell<bool>,
    ) -> io::Result<Option<Incoming>> {
        let stdout = &mut self.stdout;
        let line = &mut self.line;
        while !self.eof {
            // Even an uninterrupted stream of ready lines must yield to the process check.
            yield_now().await;
            let available = LINE_LIMIT - line.len() as u64;
            let ready = if self.backlog > 0 {
                let mut reader = (&mut *stdout).take(available.min(self.backlog));
                let n = reader.read_until(b'\n', line).await?;
                self.backlog -= n as u64;
                Ready::Line(n)
            } else if let Some(action) = self.pending.take() {
                action
            } else {
                // The supervisor resumes this future after reaping the child. Check
                // for that even if the current read is still waiting for a newline.
                let exit = poll_fn(|_| {
                    if exited.get() {
                        Poll::Ready(Ok(Ready::Exit))
                    } else {
                        Poll::Pending
                    }
                });
                let command = async {
                    let Some(input) = input else {
                        return std::future::pending().await;
                    };
                    input
                        .recv()
                        .await
                        .map(Ready::Command)
                        .map_err(|_| ErrorKind::BrokenPipe.into())
                };
                // read_until appends to line. Keep a partial line across commands.
                let mut reader = (&mut *stdout).take(available);
                let read = async { reader.read_until(b'\n', line).await.map(Ready::Line) };
                let ready = exit.or(command).or(read).await?;
                let drain = |order: &Order| {
                    matches!(order.command, Command::Answer { .. })
                        || (self.drain_before_prompt && matches!(order.command, Command::Prompt(_)))
                };
                if matches!(&ready, Ready::Command(order) if drain(order))
                    || matches!(ready, Ready::Exit)
                {
                    // A withdrawal, mode change or final result can already be in
                    // the pipe. Don't wait for future writes or inherited handles.
                    self.backlog = stdout.buffer().len() as u64 + ioctl_fionread(stdout.get_ref())?;
                    self.pending = Some(ready);
                    continue;
                }
                ready
            };
            match ready {
                Ready::Command(order) => {
                    if exited.get() {
                        continue;
                    }
                    return Ok(Some(Incoming::Command(order)));
                }
                Ready::Line(_) if line.len() as u64 >= LINE_LIMIT => {
                    return Err(Error::other("The CLI exceeded the 16 MiB message limit."));
                }
                Ready::Line(1..) if !line.ends_with(b"\n") => continue,
                Ready::Line(_) | Ready::Exit => {}
            }
            self.eof = matches!(ready, Ready::Exit | Ready::Line(0));
            // A tool's output can hold any bytes, and one of them is no reason to
            // lose the agent.
            let text = String::from_utf8_lossy(line);
            let text = text.trim();
            #[cfg(feature = "test-support")]
            assert!(text != PANIC, "a test asked for this");
            // Every protocol message is an object. Other text comes from
            // something that the CLI loaded, such as a warning.
            if text.starts_with('{') {
                if self
                    .credential
                    .as_ref()
                    .is_some_and(|key| key.exposed(text))
                {
                    return Err(Error::other(
                        "The agent returned a credential. Globe stopped this session.",
                    ));
                }
                let content = text.to_owned();
                line.clear();
                return Ok(Some(Incoming::Line(content)));
            }
            line.clear();
        }
        Ok(None)
    }
}

/// What Claude Code has under way, as far as its lines and the host's tell.
#[derive(Default)]
struct UnderWay {
    /// Between a turn's first line and its result. The CLI also starts turns by
    /// itself, when something in the background ends.
    turn: bool,
    /// The prompts whose turn has not ended.
    prompts: usize,
    /// The running turn answers none of them.
    unprompted: bool,
    tasks: Vec<Task>,
}

impl UnderWay {
    fn note(&mut self, event: &Event) {
        match event {
            Event::TurnStarted { .. } => self.turn = true,
            Event::TurnUnprompted => self.unprompted = true,
            Event::TurnFinished { .. } => {
                self.turn = false;
                if !std::mem::take(&mut self.unprompted) {
                    self.prompts = self.prompts.saturating_sub(1);
                }
            }
            Event::Background { tasks } => self.tasks.clone_from(tasks),
            _ => {}
        }
    }
}

/// The user pressed Stop. An interrupt ends the open turn, which then has a
/// result, and it ends every subagent. With no turn open there is no result, and
/// the commands in the background have to be ended one by one.
struct Stop {
    /// Names the interrupt, which the CLI answers.
    id: String,
    answered: bool,
    /// A turn was open, so its result is what ends this.
    ends_turn: bool,
    /// The tasks that were told to end.
    told: Vec<TaskId>,
}

// Claude normally cancels each permission before acknowledging Stop. Some
// interruptions only send the result. A regular turn result can leave a
// background agent waiting, so only drain after a confirmed global stop.
async fn withdraw_after_stop(
    requests: &mut HashSet<crate::session::RequestId>,
    output: &Sender<Update>,
) -> io::Result<()> {
    for request in requests.drain() {
        emit(output, Event::RequestWithdrawn { request }).await?;
    }
    Ok(())
}

async fn exchange(
    (mut stdin, mut reader): (Async<ChildStdin>, Reader),
    mut decoder: Decoder,
    settings: &Settings,
    (input, workflows): (&Receiver<Box<Order>>, &Receiver<workflows::Request>),
    output: &Sender<Update>,
    deadline: &Mutex<Option<Instant>>,
    exited: &Cell<bool>,
) -> io::Result<()> {
    let mut requests = HashSet::new();
    let mut under_way = UnderWay::default();
    let mut predictions = None;
    let mut session = None;
    let mut stopping: Option<Stop> = None;
    let mut asked = 0_u64;
    let mut next_id = || {
        asked += 1;
        format!("globe-{asked}")
    };
    emit(output, Event::ProcessStarted).await?;

    let mut pending = workflows::Pending::default();
    loop {
        let read = async { Ok(reader.next(Some(input), exited).await) };
        let cancel = async { Err(workflows.recv().await) };
        let incoming = match read.or(cancel).await {
            Ok(Ok(None)) | Err(Err(_)) => break,
            Ok(Ok(Some(incoming))) => incoming,
            Ok(Err(error)) => return Err(error),
            Err(Ok(request)) => {
                if !exited.get()
                    && stopping.is_none()
                    && let Some(line) = pending.prepare(request, &under_way.tasks, &mut next_id)
                {
                    write_line(&mut stdin, line).await?;
                }
                continue;
            }
        };
        let text = match incoming {
            Incoming::Command(order) => {
                let mut id = String::new();
                let files = order.image_paths()?;
                let pictures = files.iter().map(|file| Image::read(file));
                let pictures = pictures.collect::<io::Result<_>>()?;
                match &order.command {
                    Command::Steer { .. } => {
                        order
                            .reject_steer(output, "Claude requires a new turn for this message.")
                            .await?;
                        continue;
                    }
                    Command::Prompt(text) => {
                        if let Some(command) =
                            crate::goals::Command::parse(text, !order.pictures.is_empty())
                        {
                            crate::goals::Support::Claude
                                .command(command)
                                .map_err(Error::other)?;
                            if settings.bridge.as_ref().is_some_and(Bridge::board) {
                                return Err(Error::other(
                                    "Goals are unavailable for board agents.",
                                ));
                            }
                        }
                        under_way.prompts += 1;
                        predictions = order.suggestions.clone().filter(|access| {
                            settings.prompt_suggestions
                                && !text.trim_start().starts_with('/')
                                && !settings.bridge.as_ref().is_some_and(Bridge::board)
                                && access.generate()
                        });
                    }
                    Command::Interrupt => {
                        if stopping.is_some() {
                            continue;
                        }
                        decoder.interrupt();
                        predictions = None;
                        id = next_id();
                        stopping = Some(Stop {
                            id: id.clone(),
                            answered: false,
                            ends_turn: under_way.turn || under_way.prompts > 0,
                            told: Vec::new(),
                        });
                    }
                    Command::Answer { request, .. } => {
                        if stopping.is_some() || !requests.remove(request) {
                            continue;
                        }
                    }
                }
                let command = match &order.command {
                    Command::Prompt(text)
                        if crate::goals::Command::parse(text, !order.pictures.is_empty())
                            .is_some() =>
                    {
                        std::borrow::Cow::Owned(Command::Prompt(text.trim().to_owned()))
                    }
                    _ => order.for_provider()?,
                };
                let line = claude::encode(&command, pictures, &id);
                write_line(&mut stdin, line).await?;
                order.sent(output).await?;
                continue;
            }
            Incoming::Line(line) => line,
        };
        // A broken message could have been a request, and nobody would answer it.
        let line = claude::parse(&text).map_err(Error::other)?;
        if let Some((id, text)) = line.suggestion() {
            if !under_way.turn
                && under_way.prompts == 0
                && session.as_deref() == Some(id)
                && predictions
                    .as_ref()
                    .is_some_and(suggestions::Access::generate)
                && let Some(text) = suggestions::offer(text, "", false)
            {
                tell(output, Update::Suggestion(Some(text.to_owned()))).await?;
            }
            continue;
        }
        if line.declines_instructions() {
            return Err(Error::other(
                "It did not take this project’s instructions. Update Claude Code, or turn them off in Edit space.",
            ));
        }
        if let Some(refusal) = line.refusal().filter(|_| !exited.get()) {
            write_line(&mut stdin, refusal).await?;
        }
        pending.answered(&line);
        if let Some(stop) = &mut stopping {
            stop.answered |= line.answers() == Some(&stop.id);
        }
        if let Some(place) = line.reached() {
            tell(output, Update::Reached(place.to_owned())).await?;
        }
        if let Some(limits) = line.limits() {
            tell(output, Update::Limits(limits)).await?;
        }
        for spent in line.spent() {
            tell(output, Update::Spent(spent)).await?;
        }
        for mut event in decoder.decode(line) {
            if let Event::TurnFinished {
                outcome: crate::session::Outcome::Failed { errors },
            } = &mut event
            {
                for error in errors {
                    settings.redact(error);
                }
            }
            match event.request_expiry() {
                RequestExpiry::One(id) => {
                    requests.remove(id);
                }
                RequestExpiry::All => requests.clear(),
                RequestExpiry::None => {}
            }
            if let Event::RequestOpened { request, .. } = &event {
                requests.insert(request.clone());
            }
            match &event {
                Event::TurnStarted {
                    session: started, ..
                } => session = Some(started.as_str().to_owned()),
                Event::TurnUnprompted => predictions = None,
                Event::TurnFinished { outcome }
                    if *outcome != crate::session::Outcome::Completed =>
                {
                    predictions = None
                }
                _ => {}
            }
            under_way.note(&event);
            if matches!(event, Event::TurnFinished { .. }) && stopping.take().is_some() {
                *deadline.lock().expect("stop deadline") = None;
                if matches!(
                    event,
                    Event::TurnFinished {
                        outcome: crate::session::Outcome::Interrupted
                    }
                ) {
                    withdraw_after_stop(&mut requests, output).await?;
                }
            }
            emit(output, event).await?;
        }
        let Some(stop) = stopping.as_mut().filter(|s| s.answered && !s.ends_turn) else {
            continue;
        };
        if exited.get() {
            continue;
        }
        if under_way.turn {
            // The CLI began a turn by itself as the user pressed Stop.
            stop.id = next_id();
            stop.ends_turn = true;
            write_line(
                &mut stdin,
                claude::encode(&Command::Interrupt, Vec::new(), &stop.id),
            )
            .await?;
            emit(output, Event::Sent(Command::Interrupt)).await?;
        } else if under_way.tasks.is_empty() {
            stopping = None;
            *deadline.lock().expect("stop deadline") = None;
            withdraw_after_stop(&mut requests, output).await?;
            emit(output, Event::Stopped).await?;
        } else {
            for task in &under_way.tasks {
                if !stop.told.contains(&task.id) {
                    stop.told.push(task.id.clone());
                    write_line(&mut stdin, claude::stop_task(&task.id, next_id())).await?;
                }
            }
        }
    }
    Ok(())
}
