//! One Claude Code child per live session. A single worker orders the host's
//! writes and the CLI's replies. Only the caller applies events to its Session.

use std::collections::HashSet;
use std::env;
use std::io::{self, Error, ErrorKind};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command as Process, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender, TrySendError, bounded};
use async_io::{Async, Timer};
use futures_lite::future::FutureExt;
use futures_lite::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, WaitIdStatus, kill_process_group, waitid,
};

use crate::claude::{self, Decoder};
use crate::session::{Command, Event, Session, SessionId};

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const LINE_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub enum Update {
    Event(Event),
    Error(String),
}

pub struct Runtime {
    commands: Sender<Command>,
    worker: Option<JoinHandle<()>>,
}

impl Runtime {
    /// Queues a command without waiting for the CLI. Event::Sent confirms
    /// the entire line reached the pipe.
    pub fn send(&self, command: Command) -> Result<(), String> {
        self.commands.try_send(command).map_err(|err| match err {
            TrySendError::Closed(_) => "Claude Code has stopped. Try sending again.".into(),
            TrySendError::Full(_) => "Claude Code is busy. Try again in a moment.".into(),
        })
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // This wakes the worker even during a blocked write or a full output queue.
        self.commands.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Start Claude in the selected project. If this session has run before, the
/// CLI resumes its own conversation while Globe keeps its existing transcript.
pub fn start(executable: PathBuf, cwd: PathBuf, session: &Session) -> (Runtime, Receiver<Update>) {
    let (commands, input) = bounded(8);
    let (output, updates) = bounded(1024);
    let resume = session.info().map(|info| info.id.clone());
    let decoder = Decoder::continuing(session);
    let shutdown = commands.clone();
    let worker_output = output.clone();
    let worker = thread::Builder::new().name("claude".into()).spawn(move || {
        let output = worker_output;
        let cancelled = shutdown.closed().or(output.closed());
        let run = run(&executable, &cwd, resume.as_ref(), decoder, &input, &output);
        async_io::block_on(cancelled.or(run));
    });
    let worker = match worker {
        Ok(worker) => Some(worker),
        Err(error) => {
            let _ = output.try_send(Update::Error(format!(
                "Cannot start the Claude Code worker. {error}"
            )));
            let _ = output.try_send(Update::Event(Event::ProcessExited { code: None }));
            None
        }
    };
    (Runtime { commands, worker }, updates)
}

async fn run(
    executable: &Path,
    cwd: &Path,
    resume: Option<&SessionId>,
    decoder: Decoder,
    input: &Receiver<Command>,
    output: &Sender<Update>,
) {
    let result = match launch(executable, cwd, resume) {
        Ok(child) => drive(Agent(child), decoder, input, output).await,
        Err(error) => Err(Error::other(format!(
            "Cannot start in {}. Check the project folder and CLI installation. {error}",
            cwd.display()
        ))),
    };
    let code = match result {
        Ok(status) => {
            let code = status.exit_status();
            if code != Some(0) {
                let reason = code
                    .map(|n| format!("with code {n}"))
                    .unwrap_or_else(|| "unexpectedly".into());
                let _ = output.send(Update::Error(format!(
                    "Claude Code exited {reason}. Check the transcript and your sign-in in Settings."
                ))).await;
            }
            code
        }
        Err(error) => {
            let _ = output
                .send(Update::Error(format!("Claude Code stopped. {error}")))
                .await;
            None
        }
    };
    let _ = emit(output, Event::ProcessExited { code }).await;
}

fn launch(executable: &Path, cwd: &Path, resume: Option<&SessionId>) -> io::Result<Child> {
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
        .stderr(Stdio::null())
        .args([
            "--print",
            "--safe-mode",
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
    output
        .send(Update::Event(event))
        .await
        .map_err(|_| ErrorKind::BrokenPipe.into())
}

async fn write_command(
    stdin: &mut Async<ChildStdin>,
    command: &Command,
    interrupt: u64,
) -> io::Result<()> {
    let mut text = claude::encode(command, &format!("globe-{interrupt}"));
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

enum Ready {
    Command(Option<Command>),
    Line(io::Result<usize>),
    Tick,
}

async fn drive(
    mut child: Agent,
    mut decoder: Decoder,
    input: &Receiver<Command>,
    output: &Sender<Update>,
) -> io::Result<WaitIdStatus> {
    let mut stdin = Async::new(child.0.stdin.take().expect("piped stdin"))?;
    let mut stdout = BufReader::new(Async::new(child.0.stdout.take().expect("piped stdout"))?);
    let mut requests = HashSet::new();
    let mut interrupts = 0_u64;
    let mut stopping = None;
    let mut prompts = 0_usize;
    emit(output, Event::ProcessStarted).await?;

    let mut line = Vec::new();
    loop {
        line.clear();
        // Keep this read alive across commands. A control request can arrive
        // while only part of a line has crossed the pipe.
        let mut reader = (&mut stdout).take(LINE_LIMIT);
        let mut read = std::pin::pin!(reader.read_until(b'\n', &mut line));
        loop {
            if stopping.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(Error::new(
                    ErrorKind::TimedOut,
                    "The CLI did not respond to Stop.",
                ));
            }
            let ready = async { Ready::Command(input.recv().await.ok()) }
                .or(async { Ready::Line(read.as_mut().await) })
                .or(async {
                    // A wrapper can exit with descendants still holding stdout open.
                    Timer::after(Duration::from_millis(500)).await;
                    Ready::Tick
                })
                .await;
            match ready {
                Ready::Line(result) => {
                    if result? == 0 {
                        return child.wait_for_exit().await;
                    }
                    break;
                }
                Ready::Tick => {
                    if let Some(exit) = child.status()? {
                        return Ok(exit);
                    }
                }
                Ready::Command(None) => return Err(ErrorKind::BrokenPipe.into()),
                Ready::Command(Some(command)) => {
                    match &command {
                        Command::Prompt(_) => prompts += 1,
                        Command::Interrupt => {
                            if prompts == 0 || stopping.is_some() {
                                continue;
                            }
                            stopping = Some(Instant::now() + STOP_TIMEOUT);
                            interrupts += 1;
                        }
                        Command::Answer { request, .. } => {
                            if stopping.is_some() || !requests.remove(request) {
                                continue;
                            }
                        }
                    }
                    write_command(&mut stdin, &command, interrupts).await?;
                    emit(output, Event::Sent(command)).await?;
                }
            }
        }
        if line.len() as u64 >= LINE_LIMIT {
            return Err(Error::other("The CLI exceeded the 16 MiB message limit."));
        }
        let text = std::str::from_utf8(&line).map_err(Error::other)?.trim();
        if text.is_empty() {
            continue;
        }
        let incoming = claude::parse(text).map_err(Error::other)?;
        for event in decoder.decode(incoming) {
            match &event {
                Event::RequestOpened { request, .. } => {
                    requests.insert(request.clone());
                }
                Event::RequestWithdrawn { request } => {
                    requests.remove(request);
                }
                Event::TurnFinished { .. } => {
                    stopping = None;
                    prompts = prompts.saturating_sub(1);
                    requests.clear();
                }
                _ => {}
            }
            emit(output, event).await?;
        }
    }
}
