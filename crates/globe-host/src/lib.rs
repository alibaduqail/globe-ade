//! `globe host`: the process that owns Globe's agents, so that they go on when
//! the window closes or crashes. This is also what a window needs to find it,
//! start it and check who it is talking to.

// An error, never a panic: an agent's supervisor must not go down.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

pub mod alerts;
mod awake;
mod board;
pub mod connect;
pub mod crash;
mod far;
mod host;
mod log;
mod notify;
pub mod phone;
pub mod pipe;
pub mod server;
mod socket;
mod spaces;
mod tools;

pub use far::dial;
use host::lock;
pub use host::{Options, main, main_of_server, run, taken};
pub use socket::{connect, socket_path};
pub use spaces::Spaces;

use globe_core::login_shell;
use globe_engine::board::{Say, Told};
use serde::{Deserialize, Serialize};
use std::{
    io,
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Stdio},
    thread,
};

/// What a window asks of the host itself, as `Engine::ask_host` takes it.
#[derive(Serialize, Deserialize)]
pub enum Asked {
    Phone(phone::Ask),
    Connect(connect::Ask),
    Board(Box<Say>),
    /// Whether to tell the user about threads once this window is gone. Until
    /// then the window does.
    Notify(bool),
    /// Whether to keep the computer awake while agents work.
    StayAwake(bool),
}

/// What the host says for itself, as `Feed::Host` brings it.
#[derive(Serialize, Deserialize)]
pub enum Said {
    Phone(phone::Status),
    Connect(connect::Status),
    Board(Told),
    /// The user clicked the notification about this thread.
    Open(String),
}

/// Tells this build of Globe from any other, so that a window never links to a
/// host that reads the link differently. Read it at the start, before an update
/// can replace the program's file.
pub fn build_id() -> String {
    let file = std::env::current_exe().and_then(|path| path.metadata());
    let file = file.map(|m| format!("{} {} {}", m.len(), m.mtime(), m.mtime_nsec()));
    format!("{} {}", env!("CARGO_PKG_VERSION"), file.unwrap_or_default())
}

/// The option that names the thread a window opens on.
pub const THREAD: &str = "--thread=";

/// Opens a window on this thread, as a click on its notification does.
fn open(thread: &str) -> io::Result<()> {
    let mut window = Command::new(std::env::current_exe()?);
    window.arg(format!("{THREAD}{thread}"));
    start(window)
}

/// Starts `program host data` on its own: no terminal, none of this process's
/// pipes, and a session of its own, which it makes first thing. So closing the
/// terminal that started Globe, or Ctrl-C there, doesn't end it.
pub fn spawn(program: &Path, data: &Path) -> io::Result<()> {
    let mut host = Command::new(program);
    host.arg("host").arg(data).current_dir(data);
    login_shell::pass_on(&mut host);
    start(host)
}

fn start(mut program: Command) -> io::Result<()> {
    program
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut started = program.spawn()?;
    // Reaps it, should it end while this process runs.
    thread::spawn(move || started.wait());
    Ok(())
}
