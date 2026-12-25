//! The CLIs Globe drives, and how to start one outside a project. Signing in is
//! the window's job.

use globe_core::login_shell;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Provider {
    #[default]
    Claude,
    Codex,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    /// What its agents go by.
    pub fn brand(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }

    /// The CLI that the user's own terminal finds, or one in a usual install
    /// folder. A project can't supply it.
    pub fn program(self) -> Option<PathBuf> {
        let name = match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        };
        login_shell::find(name)
    }
}

/// Runs from `/` so the CLI cannot pick up a project's settings.
pub fn command(program: PathBuf) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir("/")
        .env("PWD", "/")
        .env("PATH", login_shell::agent_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}
