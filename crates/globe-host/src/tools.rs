//! The host side of the board pipe. The board supplies the tools and calls.

use std::{
    fs::{self, Permissions},
    io::{self, BufReader},
    net::Shutdown,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{
    pipe::{line, write_line},
    socket::{same_user, socket_path},
};
use rustix::event::{PollFd, PollFlags, poll};
use serde_json::{Value, json};

pub(crate) trait Desk: Send + Sync {
    /// The tools for the agent with this key, as MCP describes them. None for an
    /// unknown key.
    fn tools(&self, key: &str) -> Option<Value>;
    /// Runs one call. The agent gets an `Err` as a tool error.
    fn call(&self, key: &str, tool: &str, arguments: &Value) -> Result<String, String>;
}

/// Removes the files for Claude Code that a host left in `folder` when it
/// crashed. They hold keys and project memory. The caller must hold the lock on
/// the data folder (`host::lock`), `folder` must lie inside that data folder, and
/// no agent may have started yet. Then no other host is running, so nobody still
/// needs the files.
pub(crate) fn clear(folder: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    let number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        // The name that `globe_core::runtime` gives them: globe-<pid>-<n>.
        let ours = name
            .to_str()
            .and_then(|name| name.strip_prefix("globe-")?.split_once('-'))
            .is_some_and(|(pid, n)| number(pid) && number(n));
        if ours && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub(crate) struct Server {
    pub(crate) path: PathBuf,
    /// The thread stops when this one is shut down.
    stop: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        // Not only closed: an agent that started just then can hold a copy.
        let _ = self.stop.shutdown(Shutdown::Both);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

pub(crate) fn start(data: &Path, desk: Arc<dyn Desk>) -> io::Result<Server> {
    let socket = socket_path(data)?;
    let name = socket
        .file_name()
        .ok_or_else(|| io::Error::other("Invalid socket path."))?;
    let path = if name == "globe.sock" {
        socket.with_file_name("board.sock")
    } else {
        socket.with_extension("board.sock")
    };
    match fs::remove_file(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let (stop, stopped) = UnixStream::pair()?;
    let thread = thread::Builder::new().name("board".into()).spawn(move || {
        let count = Arc::new(AtomicUsize::new(0));
        loop {
            let mut ends = [
                PollFd::new(&stopped, PollFlags::IN),
                PollFd::new(&listener, PollFlags::IN),
            ];
            let looked = poll(&mut ends, None);
            if !ends[0].revents().is_empty() {
                return;
            }
            match looked
                .map_err(io::Error::from)
                .and_then(|_| listener.accept())
            {
                Ok((stream, _)) => {
                    if same_user(&stream).is_err()
                        || count
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                                (n < 64).then_some(n + 1)
                            })
                            .is_err()
                    {
                        let _ = stream.shutdown(Shutdown::Both);
                        continue;
                    }
                    let desk = desk.clone();
                    let guard = Connection(count.clone());
                    let _ = thread::Builder::new()
                        .name("board client".into())
                        .spawn(move || {
                            let _guard = guard;
                            let _ = serve(&stream, desk.as_ref());
                            // Closing is not enough on macOS: an agent that
                            // started just then can hold a copy.
                            let _ = stream.shutdown(Shutdown::Both);
                        });
                }
                // Nobody waits, or this one failed. The next one may not.
                Err(_) => thread::sleep(Duration::from_millis(25)),
            }
        }
    })?;
    Ok(Server {
        path,
        stop,
        thread: Some(thread),
    })
}

struct Connection(Arc<AtomicUsize>);
impl Drop for Connection {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn serve(mut writer: &UnixStream, desk: &dyn Desk) -> io::Result<()> {
    writer.set_nonblocking(false)?;
    writer.set_read_timeout(Some(Duration::from_secs(10)))?;
    writer.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(writer.try_clone()?);
    let first: Value = serde_json::from_slice(
        &line(&mut reader)?.ok_or_else(|| io::Error::other("Board key missing."))?,
    )?;
    let key = first.get("key").and_then(Value::as_str).unwrap_or("");
    let tools = desk.tools(key);
    write_line(
        &mut writer,
        &json!({"tools":tools.as_ref().filter(|v| v.is_array()).cloned().unwrap_or_else(|| json!([]))}),
    )?;
    writer.set_read_timeout(None)?;
    while let Some(bytes) = line(&mut reader)? {
        let request: Value = serde_json::from_slice(&bytes)?;
        let Some(id) = request.get("id").and_then(Value::as_u64) else {
            return Err(io::Error::other("Invalid board request."));
        };
        let Some(tool) = request.get("tool").and_then(Value::as_str) else {
            return Err(io::Error::other("Invalid board request."));
        };
        let result = if tools.is_some() {
            desk.call(key, tool, request.get("arguments").unwrap_or(&Value::Null))
        } else {
            Err("The Globe board does not recognize this agent.".into())
        };
        let (text, error) = match result {
            Ok(text) => (text, false),
            Err(text) => (text, true),
        };
        let answer = |text: &str, error| json!({"id":id,"text":text,"error":error});
        match write_line(&mut writer, &answer(&text, error)) {
            // Nothing went out. Say so, or the agent loses the board for good.
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                let long = "The answer is too long to send. Ask for less.";
                write_line(&mut writer, &answer(long, true))?;
            }
            sent => sent?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
