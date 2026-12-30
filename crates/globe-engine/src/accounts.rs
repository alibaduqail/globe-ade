//! The CLIs Globe drives, and how to start one outside a project. Signing in is
//! the window's job.

use globe_core::{
    login_shell,
    policy::{self, Driver},
};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Provider {
    #[default]
    Claude,
    Codex,
    Acp,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Acp => "ACP",
        }
    }

    pub fn driver(self) -> Option<Driver> {
        match self {
            Self::Claude => Some(Driver::ClaudeAgent),
            Self::Codex => Some(Driver::Codex),
            Self::Acp => None,
        }
    }

    pub fn program(self) -> Option<PathBuf> {
        // A whole-process fixture must never fall back to the owner's CLI.
        #[cfg(feature = "test-support")]
        if let Some(folder) = std::env::var_os("GLOBE_TEST_CLIS") {
            let command = match self {
                Self::Claude => "claude",
                Self::Codex => "codex",
                Self::Acp => return None,
            };
            let path = PathBuf::from(folder).join(command);
            return path.is_file().then_some(path);
        }
        policy::current().program(self.driver()?)
    }

    pub fn command(self, program: PathBuf) -> Result<Command, String> {
        let driver = self.driver().ok_or("Select a built-in provider.")?;
        let mut cli = command(program);
        policy::current().prepare(driver, &mut cli)?;
        Ok(cli)
    }
}

/// Runs from `/` so the CLI cannot pick up a project's settings.
pub fn command(program: PathBuf) -> Command {
    let mut command = Command::new(program);
    globe_core::credentials::strip(&mut command);
    command
        .current_dir("/")
        .env("PWD", "/")
        .env("PATH", login_shell::agent_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}
