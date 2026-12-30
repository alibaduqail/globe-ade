mod history;
#[cfg(test)]
mod tests;

use crate::Fault;
use async_io::{Async, Timer};
use futures_lite::FutureExt;
use globe_core::git::Checked;
pub(super) use history::History;
use std::{
    fs::File,
    io::{ErrorKind, Read, Write},
    os::{fd::AsRawFd, unix::process::ExitStatusExt},
    process::ExitStatus,
    time::{Duration, Instant},
};
use teletypewriter::{Child, ProcessReadWrite, WinsizeBuilder, create_pty_with_spawn};

pub(super) struct Shell {
    pub(super) pid: u32,
    pub(super) label: String,
    // Drop the master first. A shell exiting during startup can otherwise
    // wait for a hung-up terminal while the owner waits to reap the shell.
    io: Async<File>,
    child: Child,
    decoder: Decoder,
    drained: usize,
}

pub(super) enum Notice {
    Output(String),
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
}

impl Shell {
    pub(super) fn foreground_job(&self) -> bool {
        // A foreground command's name may be private. Publish only activity.
        let name = teletypewriter::foreground_process_name(self.io.get_ref().as_raw_fd(), self.pid);
        !matches!(name.as_str(), "" | "sh" | "bash" | "dash" | "zsh")
    }

    pub(super) fn spawn(folder: Checked, cols: u16, rows: u16) -> Result<Self, Fault> {
        // In Flatpak teletypewriter substitutes the host's login shell.
        #[cfg(target_os = "linux")]
        if std::path::Path::new("/.flatpak-info").exists() {
            return Err(Fault::Unsupported);
        }
        let cwd = folder
            .into_path()
            .into_os_string()
            .into_string()
            .map_err(|_| Fault::Invalid)?;
        let mut env = vec![
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("ENV".into(), "/dev/null".into()),
            ("BASH_ENV".into(), "/dev/null".into()),
            ("HISTFILE".into(), "/dev/null".into()),
            ("INPUTRC".into(), "/dev/null".into()),
            ("PROMPT_COMMAND".into(), String::new()),
        ];
        let mut args = vec!["-i".into()];
        let program = globe_core::credentials::terminal("/bin/sh", &mut args, &mut env);
        let mut pty =
            create_pty_with_spawn(Some(program), args, &Some(cwd), Some(env), cols, rows, 0, 0)
                .map_err(|_| Fault::Unavailable)?;
        // Child::set_winsize addresses the original master fd. Move that fd
        // into the reactor and let the temporary duplicate drop with the
        // unused signal watcher. waitpid is handled directly below.
        let duplicate = pty.reader().try_clone().map_err(|_| Fault::Unavailable)?;
        let master = std::mem::replace(pty.reader(), duplicate);
        let io = Async::new(master).map_err(|_| Fault::Unavailable)?;
        Ok(Self {
            pid: *pty.child.pid as u32,
            label: "sh".into(),
            io,
            child: pty.child,
            decoder: Decoder::default(),
            drained: 0,
        })
    }

    fn status(&self) -> Result<Option<ExitStatus>, Fault> {
        self.child
            .waitpid()
            .map(|raw| raw.map(ExitStatus::from_raw))
            .map_err(|_| Fault::Unavailable)
    }

    pub(super) async fn next(&mut self) -> Result<Notice, Fault> {
        // Even all-invalid input fits one 16 KiB output after replacement.
        let mut buf = [0; 16 * 1024 / 3 - 3];
        loop {
            // waitpid caches the result. Drain the PTY before reporting it.
            let status = self.status()?;
            // A background writer can outlive the shell and keep the PTY
            // readable indefinitely. Only drain one history window after exit.
            let available = buf.len().min(history::MAX_HISTORY - self.drained);
            let hung_up = match self.io.get_ref().read(&mut buf[..available]) {
                Ok(0) => true,
                Ok(n) => {
                    if status.is_some() {
                        self.drained += n;
                    }
                    let text = self.decoder.push(&buf[..n]);
                    if !text.is_empty() {
                        return Ok(Notice::Output(text));
                    }
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => false,
                // Linux reports EIO instead of EOF when the slave closes.
                Err(e) if e.raw_os_error() == Some(5) => true,
                Err(_) => return Err(Fault::Unavailable),
            };
            if let Some(status) = status {
                if !self.decoder.pending.is_empty() {
                    self.decoder.pending.clear();
                    return Ok(Notice::Output(char::REPLACEMENT_CHARACTER.into()));
                }
                return Ok(Notice::Exited {
                    code: status.code(),
                    signal: status.signal(),
                });
            }
            if hung_up {
                // EOF can precede the child's wait status. The fd stays readable.
                Timer::after(Duration::from_millis(10)).await;
            } else {
                // A descendant can keep the slave open past the shell's exit.
                self.io
                    .readable()
                    .or(async {
                        Timer::after(Duration::from_millis(250)).await;
                        Ok(())
                    })
                    .await
                    .map_err(|_| Fault::Unavailable)?;
            }
        }
    }

    pub(super) async fn write(&mut self, expected_pid: u32, data: &str) -> Result<(), Fault> {
        if self.pid != expected_pid {
            return Err(Fault::Stale);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut remaining = data.as_bytes();
        while !remaining.is_empty() {
            if Instant::now() >= deadline {
                return Err(Fault::Unavailable);
            }
            if self.status()?.is_some() {
                return Err(Fault::Stale);
            }
            match self.io.get_ref().write(remaining) {
                Ok(0) => return Err(Fault::Unavailable),
                Ok(n) => remaining = &remaining[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    self.io
                        .writable()
                        .or(async {
                            Timer::at(deadline).await;
                            Err(ErrorKind::TimedOut.into())
                        })
                        .await
                        .map_err(|_| Fault::Unavailable)?;
                }
                Err(_) => return Err(Fault::Unavailable),
            }
        }
        Ok(())
    }

    pub(super) fn resize(&mut self, cols: u16, rows: u16) -> Result<(), Fault> {
        if self.status()?.is_some() {
            return Err(Fault::Stale);
        }
        self.child
            .set_winsize(WinsizeBuilder {
                rows,
                cols,
                width: 0,
                height: 0,
            })
            .map_err(|_| Fault::Unavailable)
    }
}

// The registry can cancel next() between any two reads. Only an incomplete
// final code point survives a read, including when earlier bytes are invalid.
#[derive(Default)]
struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let last = self
            .pending
            .iter()
            .rposition(|b| b & 0xc0 != 0x80)
            .unwrap_or(0);
        let split =
            if std::str::from_utf8(&self.pending[last..]).is_err_and(|e| e.error_len().is_none()) {
                last
            } else {
                self.pending.len()
            };
        let text = String::from_utf8_lossy(&self.pending[..split]).into_owned();
        self.pending.drain(..split);
        text
    }
}
