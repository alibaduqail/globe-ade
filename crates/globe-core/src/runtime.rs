//! One agent process per live session. A single worker orders the host's
//! writes and the CLI's replies. Only the caller applies events to its Session.

use std::cell::Cell;
use std::collections::HashSet;
use std::future::poll_fn;
use std::io::{self, Error, ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command as Process, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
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
use serde_json::json;

use crate::claude::{self, Decoder, Image};
use crate::git::Checked;
use crate::instructions;
use crate::login_shell;
use crate::session::{Command, Event, Picture, RequestExpiry, Session, SessionId, Task, TaskId};
use crate::usage::{Limits, Spent};

pub mod codex;

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const LINE_LIMIT: u64 = 16 * 1024 * 1024;

/// A CLI that writes this line makes its worker panic, in either protocol.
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
    /// Only Claude Code has this. Codex does it on `Manual`.
    Edits,
    /// The provider's own reviewer answers in place of the user.
    Auto,
    /// Nothing is asked, and Codex runs without its sandbox.
    Bypass,
}

impl Permissions {
    /// Codex has no such choice, and a thread must not look as if it did.
    pub fn only_claude(self) -> bool {
        matches!(self, Self::Plan | Self::Edits)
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

/// What the user picked for an agent, passed on every launch. Without a model
/// or an effort, the CLI's own setting applies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permissions: Permissions,
    /// The user lets this project's `CLAUDE.md` or `AGENTS.md` instruct its agents.
    /// Codex takes them only as a thread starts.
    pub instructions: bool,
    /// For Claude Code only.
    pub own: Own,
    /// Where Globe keeps what the user pasted for this thread as a file. Claude Code
    /// reads it without a question, and Codex reads everything anyway.
    #[serde(default)]
    pub pasted: Option<PathBuf>,
}

/// What Globe gives an agent process besides what the user picked.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Kit {
    /// Added to the agent's own instructions. Empty for none. Private, so
    /// `Debug` leaves them out.
    pub instructions: String,
    pub tools: Option<Tools>,
    /// It hands work out through Globe, so the CLI's own sub-agents are off.
    pub delegates: bool,
    /// A folder only the user can read, for the files that Claude Code reads
    /// this from.
    pub folder: PathBuf,
    /// The user's own settings of Claude Code. With tools of Globe's it doesn't
    /// read them itself.
    pub own_settings: PathBuf,
}

impl std::fmt::Debug for Kit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kit")
            .field("instructions", &"[redacted]")
            .field("tools", &self.tools)
            .field("delegates", &self.delegates)
            .field("folder", &self.folder)
            .field("own_settings", &self.own_settings)
            .finish()
    }
}

/// The MCP server `globe`, which the CLI starts.
#[derive(Clone, PartialEq, Eq)]
pub struct Tools {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Secret, so `Debug` leaves the values out.
    pub env: Vec<(String, String)>,
}

impl std::fmt::Debug for Tools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tools")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &"[redacted]")
            .finish()
    }
}

struct CodexLaunch {
    resume: Option<SessionId>,
    backend: Option<String>,
    settings: Settings,
    cwd: PathBuf,
    next_block: u64,
    kit: Kit,
    /// Globe's instructions and the project's, read as the agent starts.
    told: Option<String>,
}

enum Protocol {
    Claude {
        decoder: Decoder,
        settings: Settings,
        resume: Option<Resume>,
        kit: Kit,
    },
    Codex(CodexLaunch),
}

/// What the worker reads besides its queue, whatever waits there.
#[derive(Default)]
struct Shared {
    /// When the CLI must have reacted to Stop.
    stop: Mutex<Option<Instant>>,
    note: Mutex<Option<String>>,
}

impl Shared {
    fn note(&self) -> Option<String> {
        self.note.lock().expect("note").clone()
    }

    /// Lets go of the note that went out, unless a newer one took its place.
    fn delivered(&self, note: Option<String>) {
        let mut waiting = self.note.lock().expect("note");
        if *waiting == note {
            *waiting = None;
        }
    }
}

/// Told the process id of an agent as soon as it runs, on the agent's own OS
/// thread. Write it down there, so that a crash can't leave it unknown.
pub type Started = Box<dyn FnOnce(u32) + Send>;

/// A command on its way to an agent.
pub struct Order {
    pub command: Command,
    /// What a prompt shows. The files are in `folder`.
    pub pictures: Vec<Picture>,
    pub folder: PathBuf,
}

impl From<Command> for Order {
    fn from(command: Command) -> Self {
        Self {
            command,
            pictures: Vec::new(),
            folder: PathBuf::new(),
        }
    }
}

impl Order {
    /// Where the pictures are, if all of them are there. One that is gone would
    /// leave the agent to guess what the words are about.
    fn files(&self) -> io::Result<Vec<PathBuf>> {
        let paths = self.pictures.iter().map(|picture| {
            let path = picture.path(&self.folder);
            path.filter(|path| path.is_file())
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
    commands: Sender<Order>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl Runtime {
    /// The agent reads this ahead of the next prompt. It shows in no transcript.
    /// A second one before that prompt replaces the first.
    pub fn note(&self, text: String) {
        *self.shared.note.lock().expect("note") = Some(text);
    }

    /// Queues a command without waiting for the CLI. Event::Sent confirms
    /// the entire line reached the pipe.
    pub fn send(&self, order: impl Into<Order>) -> Result<(), String> {
        let order = order.into();
        // Arm Stop when queued, even if the worker is waiting on a full update channel.
        let deadline = (order.command == Command::Interrupt)
            .then(|| self.shared.stop.lock().expect("stop deadline"));
        self.commands.try_send(order).map_err(|err| match err {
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
    kit: Kit,
    started: Started,
) -> (Runtime, Receiver<Update>) {
    spawn(
        executable,
        cwd.into_path(),
        Protocol::Claude {
            decoder: Decoder::continuing(session),
            settings,
            resume,
            kit,
        },
        started,
    )
}

#[expect(clippy::too_many_arguments, reason = "one caller, which owns them all")]
pub fn start_codex(
    executable: PathBuf,
    cwd: Checked,
    session: &Session,
    resume: Option<SessionId>,
    backend: Option<String>,
    settings: Settings,
    kit: Kit,
    started: Started,
) -> (Runtime, Receiver<Update>) {
    let cwd = cwd.into_path();
    let launch = CodexLaunch {
        resume,
        backend,
        settings,
        cwd: cwd.clone(),
        next_block: session.next_block_number(),
        kit,
        told: None,
    };
    spawn(executable, cwd, Protocol::Codex(launch), started)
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
    };
    let (commands, input) = bounded(8);
    let (output, updates) = bounded(1024);
    let shutdown = commands.clone();
    let shared = Arc::new(Shared::default());
    let worker_shared = shared.clone();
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
            &worker_shared,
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
            commands,
            worker,
            shared,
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
    input: &Receiver<Order>,
    output: &Sender<Update>,
    shared: &Shared,
) {
    let mut files = LaunchFiles::default();
    let project = match &protocol {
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
    // Together, because a CLI takes one text.
    let (Protocol::Claude { kit, .. } | Protocol::Codex(CodexLaunch { kit, .. })) = &protocol;
    let own = Some(&kit.instructions).filter(|own| !own.is_empty());
    let told: Vec<_> = own
        .into_iter()
        .chain(&project)
        .map(String::as_str)
        .collect();
    let told = (!told.is_empty()).then(|| told.join("\n\n"));
    let result = match launch(executable, cwd, &protocol, &mut files) {
        Ok(child) => {
            let agent = Agent(child);
            started(agent.0.id());
            drive(agent, protocol, told, input, output, shared).await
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
                     check whether {name} is signed in, under {ACCOUNTS}."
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
    drop(files);
    let _ = emit(output, Event::ProcessExited { code }).await;
}

#[derive(Default)]
struct LaunchFiles(Vec<PathBuf>);

impl Drop for LaunchFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl LaunchFiles {
    fn write(&mut self, folder: &Path, contents: &[u8]) -> io::Result<PathBuf> {
        let metadata = std::fs::symlink_metadata(folder)?;
        if !metadata.is_dir()
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.permissions().mode() & 0o077 != 0
        {
            return Err(Error::other(
                "The agent tools folder must be private and owned by this user.",
            ));
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let name = format!(
                "globe-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let path = folder.join(name);
            #[allow(clippy::disallowed_methods)] // A new private file, removed with the process.
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path);
            match file {
                Ok(mut file) => {
                    self.0.push(path.clone());
                    file.write_all(contents)?;
                    return Ok(path);
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

/// The identity and messaging channel of a parent CLI, which none of ours inherits.
const FOREIGN: [&str; 15] = [
    "CLAUDECODE",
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
];

fn launch(
    executable: &Path,
    cwd: &Path,
    protocol: &Protocol,
    files: &mut LaunchFiles,
) -> io::Result<Child> {
    let mut process = Process::new(executable);
    process
        .current_dir(cwd)
        .env("PWD", cwd)
        .env("PATH", login_shell::agent_path())
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // CLI diagnostics can contain credentials. Use structured turn errors and exit status.
        .stderr(Stdio::null());
    let Protocol::Claude {
        settings,
        resume,
        kit,
        ..
    } = protocol
    else {
        return process
            .args(["app-server", "--listen", "stdio://"])
            .env_remove("CODEX_THREAD_ID")
            .env_remove("CODEX_SESSION_ID")
            .spawn();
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
    let mode = match settings.permissions {
        Permissions::Plan => "plan",
        Permissions::Manual => "manual",
        Permissions::Edits => "acceptEdits",
        Permissions::Auto => "auto",
        Permissions::Bypass => "bypassPermissions",
    };
    process.args(["--permission-mode", mode]);
    let tools = kit.tools.is_some();
    process.args(claude::args(settings.own, tools));
    // Without a settings file of the user's, what counts of it comes from here.
    let mut own = match (settings.own, tools) {
        (Own::Nothing, true) => claude::own_settings(&kit.own_settings, &FOREIGN),
        _ => serde_json::Map::new(),
    };
    let pasted = settings.pasted.as_deref();
    claude::set(&mut own, settings.own, settings.permissions, pasted);
    process.args([
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
    ]);
    if settings.own == Own::Nothing {
        process.env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
    }
    if settings.permissions != Permissions::Bypass {
        // A wider rule, `git * push *`, also stops a commit whose message has the word.
        let push = [
            "Bash(git push)",
            "Bash(git push *)",
            "Bash(git -C * push)",
            "Bash(git -C * push *)",
            "Bash(git -c * push)",
            "Bash(git -c * push *)",
            "Bash(gh pr merge *)",
        ];
        for rule in push {
            claude::add_rule(&mut own, "ask", rule.into());
        }
    }
    if kit.tools.is_some() {
        // They can hold a key, which other programs could read in the arguments.
        let file = files.write(&kit.folder, &serde_json::to_vec(&own)?)?;
        process.arg("--settings").arg(file);
    } else {
        let own = serde_json::Value::Object(own);
        process.arg("--settings").arg(own.to_string());
    }
    if let Some(tools) = &kit.tools {
        let config = json!({"mcpServers":{"globe":{
            "command":tools.program, "args":tools.args,
            "env":tools.env.iter().cloned().collect::<std::collections::HashMap<_, _>>()
        }}});
        let file = files.write(&kit.folder, &serde_json::to_vec(&config)?)?;
        process
            .arg("--mcp-config")
            .arg(file)
            .arg("--allowedTools=mcp__globe");
    }
    if kit.delegates {
        process.arg("--disallowedTools=Task,SendMessage,ListAgents");
    }
    for name in FOREIGN {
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
    process.spawn()
}

struct Agent(Child);

impl Agent {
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
    input: &Receiver<Order>,
    output: &Sender<Update>,
    shared: &Shared,
) -> io::Result<WaitIdStatus> {
    let mut stdin = Async::new(child.0.stdin.take().expect("piped stdin"))?;
    let stdout = Async::new(child.0.stdout.take().expect("piped stdout"))?;
    let exited = Cell::new(false);
    let mut traffic = std::pin::pin!(async {
        match protocol {
            Protocol::Claude { decoder, .. } => {
                if let Some(told) = told {
                    write_line(&mut stdin, claude::instruct(told)).await?;
                }
                exchange(stdin, stdout, decoder, input, output, shared, &exited).await
            }
            Protocol::Codex(mut launch) => {
                launch.told = told;
                codex::exchange(stdin, stdout, launch, input, output, shared, &exited).await
            }
        }
    });

    // Keep checking the process even while an update or a write is blocked.
    let watch = async {
        loop {
            let poll = Instant::now() + Duration::from_millis(250);
            let deadline = *shared.stop.lock().expect("stop deadline");
            Timer::at(deadline.unwrap_or(poll).min(poll)).await;
            if let Some(status) = child.status()? {
                return Ok(Some(status));
            }
            if shared
                .stop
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
    Command(Order),
    Line(usize),
    Exit,
}

enum Incoming {
    Command(Order),
    Line(String),
}

struct Reader {
    stdout: BufReader<Async<ChildStdout>>,
    line: Vec<u8>,
    pending: Option<Ready>,
    backlog: u64,
    eof: bool,
}

impl Reader {
    fn new(stdout: Async<ChildStdout>) -> Self {
        Self {
            stdout: BufReader::new(stdout),
            line: Vec::new(),
            pending: None,
            backlog: 0,
            eof: false,
        }
    }

    async fn next(
        &mut self,
        input: Option<&Receiver<Order>>,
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
                let answers = |order: &Order| matches!(order.command, Command::Answer { .. });
                if matches!(&ready, Ready::Command(order) if answers(order))
                    || matches!(ready, Ready::Exit)
                {
                    // A withdrawal or final result may already be in the reader or
                    // kernel pipe. Don't wait for future writes or inherited handles.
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
            // Every message of either protocol is an object. Other text comes from
            // something that the CLI loaded, such as a warning.
            if text.starts_with('{') {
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

async fn exchange(
    mut stdin: Async<ChildStdin>,
    stdout: Async<ChildStdout>,
    mut decoder: Decoder,
    input: &Receiver<Order>,
    output: &Sender<Update>,
    shared: &Shared,
    exited: &Cell<bool>,
) -> io::Result<()> {
    let mut reader = Reader::new(stdout);
    let mut requests = HashSet::new();
    let mut under_way = UnderWay::default();
    let mut stopping: Option<Stop> = None;
    let mut asked = 0_u64;
    let mut next_id = || {
        asked += 1;
        format!("globe-{asked}")
    };
    emit(output, Event::ProcessStarted).await?;

    while let Some(incoming) = reader.next(Some(input), exited).await? {
        let text = match incoming {
            Incoming::Command(order) => {
                let mut id = String::new();
                let files = order.files()?;
                let pictures = files.iter().map(|file| Image::read(file));
                let pictures = pictures.collect::<io::Result<_>>()?;
                match &order.command {
                    Command::Prompt(_) => under_way.prompts += 1,
                    Command::Interrupt => {
                        if stopping.is_some() {
                            continue;
                        }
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
                let note = matches!(order.command, Command::Prompt(_))
                    .then(|| shared.note())
                    .flatten();
                let line = claude::encode(&order.command, note.as_deref(), pictures, &id);
                write_line(&mut stdin, line).await?;
                shared.delivered(note);
                order.sent(output).await?;
                continue;
            }
            Incoming::Line(line) => line,
        };
        // A broken message could have been a request, and nobody would answer it.
        let line = claude::parse(&text).map_err(Error::other)?;
        if line.declines_instructions() {
            return Err(Error::other(
                "It did not take this project’s instructions. Update Claude Code, or turn them off in Edit space.",
            ));
        }
        if let Some(refusal) = line.refusal().filter(|_| !exited.get()) {
            write_line(&mut stdin, refusal).await?;
        }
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
        for event in decoder.decode(line) {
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
            under_way.note(&event);
            if matches!(event, Event::TurnFinished { .. }) && stopping.take().is_some() {
                *shared.stop.lock().expect("stop deadline") = None;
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
                claude::encode(&Command::Interrupt, None, Vec::new(), &stop.id),
            )
            .await?;
            emit(output, Event::Sent(Command::Interrupt)).await?;
        } else if under_way.tasks.is_empty() {
            stopping = None;
            *shared.stop.lock().expect("stop deadline") = None;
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
