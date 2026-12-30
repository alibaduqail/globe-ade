use super::{Mode, Policy, Result, document::Providers};
use crate::login_shell;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Driver {
    ClaudeAgent,
    Codex,
    Cursor,
    Opencode,
    GithubCopilot,
    Antigravity,
    Kiro,
    Fx,
    Pi,
    Muse,
    AcpRegistry,
}

impl Driver {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::ClaudeAgent => "Claude Code",
            Self::Codex => "Codex",
            Self::Cursor => "Grok Build",
            Self::Opencode => "OpenCode",
            Self::GithubCopilot => "GitHub Copilot",
            Self::Antigravity => "Antigravity",
            Self::Kiro => "Kiro",
            Self::Fx => "fx",
            Self::Pi => "Pi",
            Self::Muse => "Muse Code",
            Self::AcpRegistry => "custom ACP agents",
        }
    }
}

impl Providers {
    pub(super) fn validate(&self) -> Result<()> {
        for (&driver, instance) in &self.instances {
            if !matches!(driver, Driver::ClaudeAgent | Driver::Codex) {
                return Err(
                    "Globe only supports provider instance pins for Claude Code and Codex.".into(),
                );
            }
            if instance.launch_args.is_some() {
                return Err(
                    "Provider launchArgs cannot be enforced by Globe’s fixed native launchers."
                        .into(),
                );
            }
            if let Some(path) = instance.binary_path.as_deref()
                && (!path.is_absolute()
                    || path
                        .components()
                        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
                    || path.file_name().is_none()
                    || path.as_os_str().len() > 4096
                    || path.to_string_lossy().chars().any(char::is_control))
            {
                return Err(
                    "A managed binaryPath must be an absolute path to an executable.".into(),
                );
            }
            let mut names = BTreeSet::new();
            for env in &instance.environment {
                if !names.insert(&env.name) {
                    return Err("Duplicate provider environment entry.".into());
                }
                let routing = matches!(
                    env.name.as_str(),
                    "CLAUDE_CODE_USE_BEDROCK"
                        | "CLAUDE_CODE_USE_VERTEX"
                        | "CLAUDE_CODE_USE_FOUNDRY"
                );
                if driver != Driver::ClaudeAgent
                    || !routing
                    || !matches!(env.value.as_str(), "0" | "1")
                {
                    return Err("Only Claude Code’s Bedrock, Vertex and Foundry routing flags (0 or 1) are supported as managed environment values.".into());
                }
            }
        }
        Ok(())
    }
}

impl Policy {
    pub fn driver(&self, driver: Driver) -> Result<()> {
        if self
            .document
            .limits
            .providers
            .allowed_drivers
            .as_ref()
            .is_some_and(|list| !list.contains(&driver))
        {
            return Err(self.denied(driver.name()));
        }
        Ok(())
    }

    pub fn api_generator(&self) -> Result<()> {
        if self.document.limits.providers.allowed_drivers.is_some() {
            return Err(self.denied("API text generators under its provider list"));
        }
        Ok(())
    }

    pub fn pinned_binary(&self, driver: Driver) -> Option<&Path> {
        self.document
            .limits
            .providers
            .instances
            .get(&driver)?
            .binary_path
            .as_deref()
    }

    pub fn program(&self, driver: Driver) -> Option<PathBuf> {
        self.driver(driver).ok()?;
        let name = match driver {
            Driver::ClaudeAgent => "claude",
            Driver::Codex => "codex",
            _ => return None,
        };
        let Some(path) = self.pinned_binary(driver) else {
            return login_shell::find(name);
        };
        let metadata = path.metadata().ok()?;
        (metadata.is_file()
            && metadata.permissions().mode() & 0o111 != 0
            && !login_shell::in_project(path, &path.canonicalize().ok()?))
        .then(|| path.to_owned())
    }

    pub fn launch_locked(&self, driver: Driver) -> bool {
        self.document.limits.max_runtime_mode.is_some()
            || self
                .document
                .limits
                .providers
                .instances
                .get(&driver)
                .is_some_and(|pin| pin.locked)
    }

    pub fn may_install(&self, driver: Driver) -> Result<()> {
        self.driver(driver)?;
        if self.launch_locked(driver) || self.pinned_binary(driver).is_some() {
            return Err(self.denied("changes to this CLI installation"));
        }
        Ok(())
    }

    pub fn prepare(&self, driver: Driver, command: &mut Command) -> Result<()> {
        crate::credentials::strip(command);
        self.driver(driver)?;
        if (self.launch_locked(driver) || self.pinned_binary(driver).is_some())
            && self.program(driver).as_deref() != Some(Path::new(command.get_program()))
        {
            return Err(self.denied("launching a different provider executable"));
        }
        if let Some(pin) = self.document.limits.providers.instances.get(&driver) {
            for variable in &pin.environment {
                command.env(&variable.name, &variable.value);
            }
        }
        Ok(())
    }

    pub fn acp(&self, path: &Path, args: &[String]) -> Result<()> {
        if self.document.limits.providers.allowed_drivers.is_none()
            && self.document.limits.max_runtime_mode.is_none()
        {
            return Ok(());
        }
        self.agent(path, args, login_shell::find)
    }

    fn agent(
        &self,
        path: &Path,
        args: &[String],
        lookup: impl Fn(&str) -> Option<std::path::PathBuf>,
    ) -> Result<()> {
        // A user-editable display name or a lookalike filename isn't a driver.
        let installed = |name: &str| {
            lookup(name).is_some_and(|known| {
                known == path || known.canonicalize().is_ok_and(|real| real == path)
            })
        };
        let exact =
            |expected: &[&str]| args.iter().map(String::as_str).eq(expected.iter().copied());
        let mut kind = Driver::AcpRegistry;
        for (driver, program, argv) in ACP {
            if exact(argv) && installed(program) {
                kind = *driver;
                break;
            }
        }
        self.driver(kind)?;
        if let Some(cap) = self.document.limits.max_runtime_mode
            && (kind == Driver::AcpRegistry || (cap != Mode::FullAccess && kind != Driver::Kiro))
        {
            return Err(format!(
                "{} limits runtime permissions. This ACP command cannot guarantee that limit.",
                self.document.organization
            ));
        }
        Ok(())
    }
}

// T3's cursor driver now runs Grok Build. The legacy Cursor CLI is generic ACP.
const ACP: &[(Driver, &str, &[&str])] = &[
    (
        Driver::Kiro,
        "kiro-cli",
        &["acp", "--agent-engine=v3", "--auth-method=cli"],
    ),
    (Driver::Fx, "fx", &["acp"]),
    (Driver::Antigravity, "agy", &["acp"]),
    (Driver::Opencode, "opencode", &["acp"]),
    (
        Driver::Opencode,
        "opencode",
        crate::runtime::opencode::ARGUMENTS,
    ),
    (Driver::GithubCopilot, "copilot", &["--acp", "--stdio"]),
    (Driver::Cursor, "grok", &["agent", "stdio"]),
    (Driver::Muse, "muse", &["acp"]),
    (Driver::Pi, "pi", crate::runtime::PI_RPC_ARGS),
    (Driver::Pi, "pi-acp", &[]),
];
