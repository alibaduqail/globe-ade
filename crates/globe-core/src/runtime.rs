//! One agent process per live session. A single worker orders the host's
//! writes and the CLI's replies. Only the caller applies events to its Session.

use std::cell::Cell;
use std::collections::HashSet;
use std::env;
use std::future::poll_fn;
use std::io::{self, Error, ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command as Process, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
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

use crate::claude::{self, Decoder};
use crate::git::Checked;
use crate::session::{Command, Event, RequestExpiry, Session, SessionId};

pub(crate) mod codex;

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const LINE_LIMIT: u64 = 16 * 1024 * 1024;

pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

type Watcher = dyn Fn(u32) -> io::Result<Box<dyn Send>> + Send + Sync;
static WATCHER: OnceLock<Box<Watcher>> = OnceLock::new();

/// Tells `watcher` of each agent process, before it gets a prompt. What it
/// hands back is dropped once the process is gone, and an error ends the
/// process. A process that outlives its agents calls this once, at its start.
pub fn watch_processes(watcher: impl Fn(u32) -> io::Result<Box<dyn Send>> + Send + Sync + 'static) {
    let _ = WATCHER.set(Box::new(watcher));
}

#[derive(Debug)]
pub enum Update {
    Event(Event),
    Error(String),
}

/// What the agent may do without asking the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permissions {
    /// The user answers each request.
    #[default]
    Manual,
    /// The provider's own reviewer answers in place of the user.
    Auto,
    /// Nothing is asked, and Codex runs without its sandbox.
    Bypass,
}

/// What the user picked for an agent, passed on every launch. Without a model
/// or an effort, the CLI's own setting applies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permissions: Permissions,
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
}

impl std::fmt::Debug for Kit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kit")
            .field("instructions", &"[redacted]")
            .field("tools", &self.tools)
            .field("delegates", &self.delegates)
            .field("folder", &self.folder)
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
}

enum Protocol {
    Claude {
        decoder: Decoder,
        settings: Settings,
        resume: Option<SessionId>,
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

pub struct Runtime {
    commands: Sender<Command>,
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
    pub fn send(&self, command: Command) -> Result<(), String> {
        // Arm Stop when queued, even if the worker is waiting on a full update channel.
        let deadline = (command == Command::Interrupt)
            .then(|| self.shared.stop.lock().expect("stop deadline"));
        self.commands.try_send(command).map_err(|err| match err {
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
    resume: Option<SessionId>,
    settings: Settings,
    kit: Kit,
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
    )
}

pub fn start_codex(
    executable: PathBuf,
    cwd: Checked,
    session: &Session,
    resume: Option<SessionId>,
    backend: Option<String>,
    settings: Settings,
    kit: Kit,
) -> (Runtime, Receiver<Update>) {
    let cwd = cwd.into_path();
    let launch = CodexLaunch {
        resume,
        backend,
        settings,
        cwd: cwd.clone(),
        next_block: session.next_block_number(),
        kit,
    };
    spawn(executable, cwd, Protocol::Codex(launch))
}

fn spawn(executable: PathBuf, cwd: PathBuf, protocol: Protocol) -> (Runtime, Receiver<Update>) {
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
        let ended = catch_unwind(AssertUnwindSafe(|| {
            let cancelled = shutdown.closed().or(output.closed());
            let run = run(
                &executable,
                &cwd,
                name,
                protocol,
                &input,
                &output,
                &worker_shared,
            );
            async_io::block_on(cancelled.or(run));
        }));
        // A bug in an adapter ends its own agent only. The unwinding has ended
        // the process, so say that it stopped.
        if ended.is_err() {
            let told = async {
                let error = format!("{name} stopped. Globe hit a bug while reading it.");
                let _ = output.send(Update::Error(error)).await;
                let _ = emit(&output, Event::ProcessExited { code: None }).await;
            };
            async_io::block_on(shutdown.closed().or(told));
        }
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

async fn run(
    executable: &Path,
    cwd: &Path,
    name: &str,
    protocol: Protocol,
    input: &Receiver<Command>,
    output: &Sender<Update>,
    shared: &Shared,
) {
    let mut files = LaunchFiles::default();
    let result = match launch(executable, cwd, &protocol, &mut files) {
        Ok(child) => match Agent::watched(child) {
            Ok(agent) => drive(agent, protocol, input, output, shared).await,
            Err(error) => Err(error),
        },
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
                    "{name} exited {reason}. Check the transcript and your sign-in in Settings."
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

fn launch(
    executable: &Path,
    cwd: &Path,
    protocol: &Protocol,
    files: &mut LaunchFiles,
) -> io::Result<Child> {
    // Finder's PATH can omit Homebrew's Node interpreter. Never let a
    // relative PATH entry resolve against the selected project.
    let path = env::var_os("PATH").unwrap_or_default();
    let folders = ["/opt/homebrew/bin", "/usr/local/bin"]
        .into_iter()
        .map(PathBuf::from)
        .chain(env::split_paths(&path).filter(|dir| dir.is_absolute()));
    let mut process = Process::new(executable);
    process
        .current_dir(cwd)
        .env("PWD", cwd)
        .env("PATH", env::join_paths(folders).map_err(Error::other)?)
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
        Permissions::Manual => "manual",
        Permissions::Auto => "auto",
        Permissions::Bypass => "bypassPermissions",
    };
    process.args(["--permission-mode", mode]);
    process.args([
        "--print",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--include-partial-messages",
        "--verbose",
        "--permission-prompt-tool",
        "stdio",
    ]);
    process.env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
    if settings.permissions != Permissions::Bypass {
        // A wider rule, `git * push *`, also stops a commit whose message has the word.
        let ask = serde_json::json!({"permissions":{"ask":[
            "Bash(git push)", "Bash(git push *)",
            "Bash(git -C * push)", "Bash(git -C * push *)",
            "Bash(git -c * push)", "Bash(git -c * push *)",
            "Bash(gh pr merge *)",
        ]}});
        process.arg("--settings").arg(ask.to_string());
    }
    if !kit.instructions.is_empty() {
        let file = files.write(&kit.folder, kit.instructions.as_bytes())?;
        process.arg("--append-system-prompt-file").arg(file);
    }
    if let Some(tools) = &kit.tools {
        let config = serde_json::json!({"mcpServers":{"globe":{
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
    // Do not inherit the identity or messaging channel of a parent CLI.
    for name in [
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
    ] {
        process.env_remove(name);
    }
    if let Some(id) = resume {
        let id = id.as_str();
        if id.is_empty() || id.starts_with('-') || id.chars().any(char::is_whitespace) {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Invalid saved session ID.",
            ));
        }
        process.args(["--resume", id]);
    }
    process.spawn()
}

/// The process, and the watcher's hold on it, which is let go after it ends.
struct Agent(Child, Option<Box<dyn Send>>);

impl Agent {
    fn watched(child: Child) -> io::Result<Self> {
        let mut agent = Self(child, None);
        if let Some(watcher) = WATCHER.get() {
            agent.1 = Some(watcher(agent.0.id())?);
        }
        Ok(agent)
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
    output
        .send(Update::Event(event))
        .await
        .map_err(|_| ErrorKind::BrokenPipe.into())
}

async fn write_command(
    stdin: &mut Async<ChildStdin>,
    command: &Command,
    note: Option<&str>,
    interrupt: u64,
) -> io::Result<()> {
    let mut text = claude::encode(command, note, &format!("globe-{interrupt}"));
    text.push('\n');
    stdin
        .write_all(text.as_bytes())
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
    input: &Receiver<Command>,
    output: &Sender<Update>,
    shared: &Shared,
) -> io::Result<WaitIdStatus> {
    let stdin = Async::new(child.0.stdin.take().expect("piped stdin"))?;
    let stdout = Async::new(child.0.stdout.take().expect("piped stdout"))?;
    let exited = Cell::new(false);
    let mut traffic = std::pin::pin!(async {
        match protocol {
            Protocol::Claude { decoder, .. } => {
                exchange(stdin, stdout, decoder, input, output, shared, &exited).await
            }
            Protocol::Codex(launch) => {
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
    Command(Command),
    Line(usize),
    Exit,
}

enum Incoming {
    Command(Command),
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
        input: Option<&Receiver<Command>>,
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
                if matches!(ready, Ready::Command(Command::Answer { .. }) | Ready::Exit) {
                    // A withdrawal or final result may already be in the reader or
                    // kernel pipe. Don't wait for future writes or inherited handles.
                    self.backlog = stdout.buffer().len() as u64 + ioctl_fionread(stdout.get_ref())?;
                    self.pending = Some(ready);
                    continue;
                }
                ready
            };
            match ready {
                Ready::Command(command) => {
                    if exited.get() {
                        continue;
                    }
                    return Ok(Some(Incoming::Command(command)));
                }
                Ready::Line(_) if line.len() as u64 >= LINE_LIMIT => {
                    return Err(Error::other("The CLI exceeded the 16 MiB message limit."));
                }
                Ready::Line(1..) if !line.ends_with(b"\n") => continue,
                Ready::Line(_) | Ready::Exit => {}
            }
            self.eof = matches!(ready, Ready::Exit | Ready::Line(0));
            let text = std::str::from_utf8(line).map_err(Error::other)?.trim();
            if !text.is_empty() {
                let content = text.to_owned();
                line.clear();
                return Ok(Some(Incoming::Line(content)));
            }
            line.clear();
        }
        Ok(None)
    }
}

async fn exchange(
    mut stdin: Async<ChildStdin>,
    stdout: Async<ChildStdout>,
    mut decoder: Decoder,
    input: &Receiver<Command>,
    output: &Sender<Update>,
    shared: &Shared,
    exited: &Cell<bool>,
) -> io::Result<()> {
    let mut reader = Reader::new(stdout);
    let mut requests = HashSet::new();
    let mut interrupts = 0_u64;
    let mut stopping = false;
    let mut prompts = 0_usize;
    emit(output, Event::ProcessStarted).await?;

    while let Some(incoming) = reader.next(Some(input), exited).await? {
        #[cfg(feature = "test-support")]
        if matches!(&incoming, Incoming::Line(line) if line == "globe-test-panic") {
            panic!("a test asked this adapter to panic");
        }
        let text = match incoming {
            Incoming::Command(command) => {
                match &command {
                    Command::Prompt(_) => prompts += 1,
                    Command::Interrupt => {
                        if prompts == 0 {
                            *shared.stop.lock().expect("stop deadline") = None;
                            continue;
                        }
                        if stopping {
                            continue;
                        }
                        stopping = true;
                        interrupts += 1;
                    }
                    Command::Answer { request, .. } => {
                        if stopping || !requests.remove(request) {
                            continue;
                        }
                    }
                }
                let note = matches!(command, Command::Prompt(_))
                    .then(|| shared.note())
                    .flatten();
                write_command(&mut stdin, &command, note.as_deref(), interrupts).await?;
                shared.delivered(note);
                emit(output, Event::Sent(command)).await?;
                continue;
            }
            Incoming::Line(line) => line,
        };
        let events = decoder.decode(claude::parse(&text).map_err(Error::other)?);
        for event in events {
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
            if matches!(event, Event::TurnFinished { .. }) {
                if stopping {
                    stopping = false;
                    *shared.stop.lock().expect("stop deadline") = None;
                }
                prompts = prompts.saturating_sub(1);
            }
            emit(output, event).await?;
        }
    }
    Ok(())
}
