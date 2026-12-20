//! One Claude Code child per live session. A single worker orders the host's
//! writes and the CLI's replies. Only the caller applies events to its Session.

use std::cell::Cell;
use std::collections::HashSet;
use std::env;
use std::future::poll_fn;
use std::io::{self, Error, ErrorKind};
use std::os::unix::process::CommandExt;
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

use crate::claude::{self, Decoder};
use crate::session::{Command, Event, RequestExpiry, Session, SessionId};

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const LINE_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub enum Update {
    Event(Event),
    Error(String),
}

pub struct Runtime {
    commands: Sender<Command>,
    stop: Arc<Mutex<Option<Instant>>>,
    worker: Option<JoinHandle<()>>,
}

impl Runtime {
    /// Queues a command without waiting for the CLI. Event::Sent confirms
    /// the entire line reached the pipe.
    pub fn send(&self, command: Command) -> Result<(), String> {
        // Arm Stop when queued, even if the worker is waiting on a full update channel.
        let deadline =
            (command == Command::Interrupt).then(|| self.stop.lock().expect("stop deadline"));
        self.commands.try_send(command).map_err(|err| match err {
            TrySendError::Closed(_) => "Claude Code has stopped. Try sending again.",
            TrySendError::Full(_) => "Claude Code is busy. Try again in a moment.",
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

/// Start Claude in the selected project. If this session has run before, the
/// CLI resumes its own conversation while Globe keeps its existing transcript.
pub fn start(executable: PathBuf, cwd: PathBuf, session: &Session) -> (Runtime, Receiver<Update>) {
    let (commands, input) = bounded(8);
    let (output, updates) = bounded(1024);
    let resume = session.info().map(|info| info.id.clone());
    let decoder = Decoder::continuing(session);
    let shutdown = commands.clone();
    let stop = Arc::new(Mutex::new(None));
    let deadline = stop.clone();
    let worker_output = output.clone();
    let worker = thread::Builder::new().name("claude".into()).spawn(move || {
        let output = worker_output;
        let cancelled = shutdown.closed().or(output.closed());
        let run = run(
            &executable,
            &cwd,
            resume.as_ref(),
            decoder,
            &input,
            &output,
            &deadline,
        );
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
    (
        Runtime {
            commands,
            worker,
            stop,
        },
        updates,
    )
}

async fn run(
    executable: &Path,
    cwd: &Path,
    resume: Option<&SessionId>,
    decoder: Decoder,
    input: &Receiver<Command>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
) {
    let result = match launch(executable, cwd, resume) {
        Ok(child) => drive(Agent(child), decoder, input, output, stop).await,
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

async fn drive(
    mut child: Agent,
    decoder: Decoder,
    input: &Receiver<Command>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
) -> io::Result<WaitIdStatus> {
    let stdin = Async::new(child.0.stdin.take().expect("piped stdin"))?;
    let stdout = Async::new(child.0.stdout.take().expect("piped stdout"))?;
    let exited = Cell::new(false);
    let mut traffic = std::pin::pin!(exchange(
        stdin, stdout, decoder, input, output, stop, &exited
    ));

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
    Command(Command),
    Line(usize),
    Exit,
}

async fn exchange(
    mut stdin: Async<ChildStdin>,
    stdout: Async<ChildStdout>,
    mut decoder: Decoder,
    input: &Receiver<Command>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
    exited: &Cell<bool>,
) -> io::Result<()> {
    let mut stdout = BufReader::new(stdout);
    let mut requests = HashSet::new();
    let mut interrupts = 0_u64;
    let mut stopping = false;
    let mut prompts = 0_usize;
    emit(output, Event::ProcessStarted).await?;

    let mut line = Vec::new();
    let mut pending = None;
    let mut backlog = 0;
    loop {
        // Even an uninterrupted stream of ready lines must yield to the process check.
        yield_now().await;
        let available = LINE_LIMIT - line.len() as u64;
        let ready = if backlog > 0 {
            let mut reader = (&mut stdout).take(available.min(backlog));
            let n = reader.read_until(b'\n', &mut line).await?;
            backlog -= n as u64;
            Ready::Line(n)
        } else if let Some(action) = pending.take() {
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
                input
                    .recv()
                    .await
                    .map(Ready::Command)
                    .map_err(|_| ErrorKind::BrokenPipe.into())
            };
            // read_until appends to line. Keep a partial line across commands.
            let mut reader = (&mut stdout).take(available);
            let read = async { reader.read_until(b'\n', &mut line).await.map(Ready::Line) };
            let ready = exit.or(command).or(read).await?;
            if matches!(ready, Ready::Command(Command::Answer { .. }) | Ready::Exit) {
                // A withdrawal or final result may already be in the reader or
                // kernel pipe. Don't wait for future writes or inherited handles.
                backlog = stdout.buffer().len() as u64 + ioctl_fionread(stdout.get_ref())?;
                pending = Some(ready);
                continue;
            }
            ready
        };
        match ready {
            Ready::Command(command) => {
                if exited.get() {
                    continue;
                }
                match &command {
                    Command::Prompt(_) => prompts += 1,
                    Command::Interrupt => {
                        if prompts == 0 {
                            *stop.lock().expect("stop deadline") = None;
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
                write_command(&mut stdin, &command, interrupts).await?;
                emit(output, Event::Sent(command)).await?;
                continue;
            }
            Ready::Line(_) if line.len() as u64 >= LINE_LIMIT => {
                return Err(Error::other("The CLI exceeded the 16 MiB message limit."));
            }
            Ready::Line(1..) if !line.ends_with(b"\n") => continue,
            Ready::Line(_) | Ready::Exit => {}
        }
        let text = std::str::from_utf8(&line).map_err(Error::other)?.trim();
        let events = if text.is_empty() {
            Vec::new()
        } else {
            decoder.decode(claude::parse(text).map_err(Error::other)?)
        };
        line.clear();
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
                    *stop.lock().expect("stop deadline") = None;
                }
                prompts = prompts.saturating_sub(1);
            }
            emit(output, event).await?;
        }
        if matches!(ready, Ready::Exit | Ready::Line(0)) {
            return Ok(());
        }
    }
}
