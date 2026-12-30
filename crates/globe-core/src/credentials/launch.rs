//! An API key can belong to one built-in CLI in a project. Only its worker
//! resolves the reference. The thread retains the selection to detect edits.
use super::{Agent, Binding, Config, Result, STALE, TIMEOUT, read};
use crate::{login_shell, policy};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use zeroize::Zeroizing;

const ROUTE: &str = "The selected provider uses custom routing. Remove its 1Password binding in Settings → Secrets before continuing.";
const UNTRUSTED: &str = "A 1Password binding requires the installed provider outside the project.";
const INVALID_KEY: &str = "This field is not a usable API key. Check Settings → Secrets.";

#[derive(Clone, PartialEq, Eq)]
pub struct Access {
    root: PathBuf,
    project: String,
    agent: Agent,
    account: String,
    field: Binding,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access")
            .field("agent", &self.agent)
            .finish_non_exhaustive()
    }
}

pub fn reserved(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"OP_")
}

pub fn check_key(bytes: &[u8]) -> Result<()> {
    ((8..=16384).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\')))
    .then_some(())
    .ok_or(INVALID_KEY)
}

fn inherited() -> &'static [String] {
    static KEYS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| {
        std::env::vars_os()
            .filter(|(key, _)| reserved(key))
            .filter_map(|(key, _)| key.into_string().ok())
            .collect()
    })
}

// teletypewriter accepts extra environment entries, but has no remove operation.
pub fn terminal<'a>(
    program: &'a str,
    args: &mut Vec<String>,
    variables: &mut Vec<(String, String)>,
) -> &'a str {
    terminal_with(program, args, variables, inherited())
}

pub(super) fn terminal_with<'a>(
    program: &'a str,
    args: &mut Vec<String>,
    variables: &mut Vec<(String, String)>,
    names: &[String],
) -> &'a str {
    variables.retain(|(name, _)| !reserved(name.as_ref()));
    if names.is_empty() {
        return program;
    }
    let mut clean = Vec::with_capacity(names.len() * 2 + args.len() + 1);
    for name in names {
        clean.push("-u".into());
        clean.push(name.clone());
    }
    clean.push(program.to_owned());
    clean.append(args);
    *args = clean;
    "/usr/bin/env"
}

pub fn strip(command: &mut Command) {
    let explicit: Vec<_> = command
        .get_envs()
        .filter(|(k, v)| v.is_some() && reserved(k))
        .map(|(k, _)| k.to_owned())
        .collect();
    for key in explicit {
        command.env_remove(key);
    }
    for key in inherited() {
        command.env_remove(key);
    }
}

impl Access {
    pub fn load(root: &Path, project: &str, agent: Agent) -> Result<Option<Arc<Self>>> {
        let profile = Config::read(root)?;
        let Some(field) = profile.binding(project, agent) else {
            return Ok(None);
        };
        let account = profile.providers.get(&field.provider).ok_or(STALE)?;
        Ok(Some(Arc::new(Self {
            root: root.into(),
            project: project.into(),
            agent,
            account: account.clone(),
            field: field.clone(),
        })))
    }

    pub(crate) fn prepare(
        &self,
        command: &mut Command,
        agent: Agent,
        cwd: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<Filter> {
        let installed = policy::current().program(agent.driver()).ok_or(UNTRUSTED)?;
        let actual = Path::new(command.get_program()).to_owned();
        let canonical = actual.canonicalize().map_err(|_| UNTRUSTED)?;
        if actual != installed
            || !actual.is_absolute()
            || actual.starts_with(cwd)
            || canonical.starts_with(cwd)
            || login_shell::in_project(&actual, &canonical)
        {
            return Err(UNTRUSTED);
        }
        let custom = |key: &str| {
            command
                .get_envs()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.map(OsStr::to_owned))
                .unwrap_or_else(|| std::env::var_os(key))
                .is_some_and(|v| !v.is_empty() && v != "0")
        };
        let rerouted = match agent {
            Agent::Claude => [
                "ANTHROPIC_BASE_URL",
                "CLAUDE_CODE_USE_BEDROCK",
                "CLAUDE_CODE_USE_VERTEX",
                "CLAUDE_CODE_USE_FOUNDRY",
            ]
            .into_iter()
            .any(custom),
            Agent::Codex => custom("OPENAI_BASE_URL"),
        };
        if rerouted {
            return Err(ROUTE);
        }
        self.authorize(command, agent, |account, reference| {
            let value = read(Some(account), reference, TIMEOUT, &cancelled)?;
            if cancelled() || actual.canonicalize().ok().as_ref() != Some(&canonical) {
                return Err(STALE);
            }
            Ok(value)
        })
    }

    pub(super) fn authorize(
        &self,
        command: &mut Command,
        agent: Agent,
        resolve: impl FnOnce(&str, &str) -> Result<Zeroizing<Vec<u8>>>,
    ) -> Result<Filter> {
        let current = || {
            Self::load(&self.root, &self.project, self.agent)
                .is_ok_and(|now| now.as_deref() == Some(self))
        };
        if self.agent != agent || !current() {
            return Err(STALE);
        }
        let mut bytes = resolve(&self.account, &self.field.reference)?;
        if !current() {
            return Err(STALE);
        }
        check_key(&bytes)?;
        let secret = Zeroizing::new(
            String::from_utf8(std::mem::take(&mut *bytes)).map_err(|_| INVALID_KEY)?,
        );
        for key in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "OPENAI_API_KEY",
            "CODEX_API_KEY",
        ] {
            command.env_remove(key);
        }
        command.env(agent.variable(), secret.as_str());
        Ok(Filter(secret))
    }
}

pub(crate) struct Filter(Zeroizing<String>);

impl Filter {
    pub(crate) fn exposed(&self, text: &str) -> bool {
        if text.contains(self.0.as_str()) {
            return true;
        }
        if !text.contains("\\u") && !text.contains("\\/") {
            return false;
        }
        let Ok(decoded) = serde_json::from_str::<serde_json::Value>(text) else {
            return true;
        };
        !serde_json::to_string(&decoded).is_ok_and(|json| !json.contains(self.0.as_str()))
    }
}
