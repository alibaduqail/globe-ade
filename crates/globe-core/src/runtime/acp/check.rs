//! Explicit setup actions. No project, permission grants, prompt, saved
//! session, parent credentials, or MCP bridge go to the discovery process.
//! A private agent signs in and lists models in the folders it launches with.
use super::{AcpModels, Connection, Launch, SessionPolicy};
use crate::git::Workspace;
use crate::runtime::{Protocol, Reader, Settings, launch, pi};
use futures_lite::future::FutureExt;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{self, Error, ErrorKind},
    path::Path,
};

pub enum Check {
    Status,
    Models,
    SignIn(Method),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Method {
    id: String,
    name: String,
}

impl Method {
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    SignedIn,
    SignedOut,
    NotRequired,
    Unknown,
}

pub struct Report {
    pub auth: Auth,
    pub methods: Vec<Method>,
    pub images: bool,
    pub resume: bool,
    pub models: Option<AcpModels>,
}

/// Runs an installed command once. Never invoke on a passive refresh.
/// Dropping this future stops the CLI, including a pending sign-in.
/// `config_home` must be the folder that the agent's launches use.
pub async fn check(
    executable: &Path,
    args: &[String],
    config_home: Option<&Path>,
    action: Check,
) -> io::Result<Report> {
    let executable = executable.to_owned();
    let args = args.to_vec();
    let settings = Settings {
        config_home: config_home.map(Path::to_owned),
        ..Settings::default()
    };
    let (reply, result) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("ACP setup".into())
        .spawn(move || {
            async_io::block_on(reply.closed().or(async {
                let found = probe(&executable, args, settings, action).await;
                let _ = reply.send(found).await;
            }));
        })?;
    result
        .recv()
        .await
        .map_err(|_| Error::other("The ACP setup worker stopped."))?
}

async fn probe(
    executable: &Path,
    args: Vec<String>,
    settings: Settings,
    action: Check,
) -> io::Result<Report> {
    let scratch = tempfile::tempdir()?;
    let cwd = Workspace::Project(scratch.path().canonicalize()?)
        .check()
        .map_err(|_| Error::other("The temporary folder is unavailable."))?
        .into_path();
    let config = Launch {
        session: Default::default(),
        policy: SessionPolicy::for_command(executable, &args),
        args,
        cwd: cwd.clone(),
        resume: None,
        settings,
        next_block: 0,
        next_request: 0,
    };
    if pi::selected(&config.args) {
        return pi::probe(executable, config, action).await;
    }
    if crate::runtime::opencode::selected(executable, &config.args) {
        return crate::runtime::opencode::probe(executable, config, action).await;
    }
    let can_plan = super::can_negotiate_plan(executable, &config.args);
    let (mut child, _config) = launch(executable, &cwd, &Protocol::Acp(config), || false)?;
    let (stdin, stdout) = child.channels()?;
    let exited = Cell::new(false);
    let mut agent = Connection {
        v2: None,
        pending_commands: None,
        stdin,
        reader: Reader::new(stdout),
        exited: &exited,
        next: 0,
        hide_errors: true,
    };
    let hello = agent.initialize(false).await?;
    let caps = &hello["agentCapabilities"];
    let mut report = Report {
        auth: Auth::Unknown,
        methods: methods(&hello, agent.v2.is_some()),
        images: caps["promptCapabilities"]["image"] == true,
        resume: super::setup::reopen(caps).is_some(),
        models: None,
    };
    match action {
        Check::Models => {
            let cwd = cwd
                .to_str()
                .ok_or_else(|| Error::other("ACP requires a UTF-8 folder."))?;
            match agent.new_session(json!({"cwd":cwd,"mcpServers":[]})).await {
                Ok((_, setup)) => report.models = Some(AcpModels::offered(&setup, can_plan)),
                Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                    report.auth = Auth::SignedOut
                }
                Err(error) => return Err(error),
            }
            return Ok(report);
        }
        Check::SignIn(method) => {
            if !report.methods.contains(&method) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "The agent's sign-in methods changed.",
                ));
            }
            let login = if agent.v2.is_some() {
                "auth/login"
            } else {
                "authenticate"
            };
            agent.call(login, json!({"methodId":method.id})).await?;
        }
        Check::Status => {}
    }
    if caps["auth"]["status"].is_object() {
        let status = agent.call("auth/status", json!({})).await?;
        report.auth = match status["state"].as_str() {
            Some("authenticated") => Auth::SignedIn,
            Some("unauthenticated") => Auth::SignedOut,
            Some("not_required") => Auth::NotRequired,
            _ => Auth::Unknown,
        };
    }
    Ok(report)
}

// Only the agent-managed flow can complete on this transport. Never use
// terminal args, env or URLs supplied by another process as local commands.
fn methods(hello: &Value, v2: bool) -> Vec<Method> {
    let key = if v2 { "methodId" } else { "id" };
    let Some(methods) = hello["authMethods"].as_array() else {
        return Vec::new();
    };
    if methods.len() > 32 {
        return Vec::new();
    }
    methods
        .iter()
        .filter_map(|method| {
            if (v2 || !method["type"].is_null()) && method["type"] != "agent" {
                return None;
            }
            let id = method[key].as_str()?;
            let name = method["name"].as_str()?.trim();
            if id.trim().is_empty()
                || id.len() > 180
                || id.chars().any(char::is_control)
                || name.is_empty()
                || name.len() > 64
                || name.chars().any(char::is_control)
                || methods.iter().filter(|m| m[key] == id).count() != 1
            {
                return None;
            }
            Some(Method {
                id: id.to_owned(),
                name: name.to_owned(),
            })
        })
        .collect()
}
