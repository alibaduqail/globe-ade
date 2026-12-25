//! The CLIs Globe drives, and how to start one outside a project. Signing in is
//! the window's job.

use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

const CHILD_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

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

    /// The CLI in a trusted install location.
    pub fn program(self) -> Option<PathBuf> {
        let name = match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        };
        ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
            .into_iter()
            .map(PathBuf::from)
            .chain(dirs::home_dir().map(|home| home.join(".local/bin")))
            .map(|folder| folder.join(name))
            .find(|path| path.is_absolute() && path.is_file())
    }
}

/// Runs from `/` so the CLI cannot pick up a project's settings.
pub fn command(program: PathBuf) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir("/")
        .env("PWD", "/")
        .env("PATH", CHILD_PATH)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}
