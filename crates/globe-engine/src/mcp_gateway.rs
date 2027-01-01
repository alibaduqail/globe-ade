//! The host keeps upstream grants. Each provider gets a local route for the
//! lifetime of one agent, with authority over that project's servers only.
pub mod apps;
mod auth;
mod discovery;
mod messages;
mod peers;
pub(crate) use peers::{Peer, PeerId, Peers, ReadTool};
mod relay;
mod stdio;
mod store;
mod wire;
pub use auth::Pending;
pub use discovery::{Approval, discover};
pub(crate) use relay::{Gateway, bind};
pub use stdio::Stdio;
#[cfg(feature = "test-support")]
pub mod testing {
    pub use super::wire::{Request, client, incoming};
}
#[cfg(test)]
pub(crate) mod tests;

use crate::saved_file::ProfileLock;
use globe_core::{
    policy::{self, Capability},
    runtime::servers::{Config, Server, Transport},
};
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::Mutex,
};
use store::Grant;
use url::Url;
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const STALE: &str = "The server or project changed. Reload Tools and try again.";
const LOCKED: &str = "Couldn’t access the project sign-in in Keychain.";
const SIGN_IN: &str = "Sign in again from Settings → Tools and skills for this project.";
const INVALID: &str = "Use an HTTPS MCP server without credentials or extra headers.";

// Keep a refresh, profile replacement and sign-out from racing for one grant.
static COMMIT: Mutex<()> = Mutex::new(());

#[derive(Clone)]
struct Target {
    root: PathBuf,
    project: String,
    name: String,
    url: String,
    reference: String,
    enabled: bool,
}

fn endpoint(text: &str) -> Result<Url> {
    let url = Url::parse(text).map_err(|_| INVALID)?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    if !(url.scheme() == "https" || url.scheme() == "http" && local)
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || text.chars().any(char::is_control)
    {
        return Err(INVALID.into());
    }
    Ok(url)
}

impl Target {
    fn select(root: &Path, project: &str, name: &str) -> Result<Self> {
        Self::from_profile(root, project, name, &Config::read(root)?)
    }

    fn from_profile(root: &Path, project: &str, name: &str, profile: &Config) -> Result<Self> {
        policy::current().require(Capability::McpGateway)?;
        if project.is_empty() {
            return Err("Choose a project to sign in.".into());
        }
        let table = profile.effective(Some(project));
        let Some(Server {
            transport: Transport::Http { url, headers },
            enabled,
        }) = table.servers.get(name)
        else {
            return Err("Choose an HTTP server without header references to sign in.".into());
        };
        if !headers.is_empty() {
            return Err(INVALID.into());
        }
        endpoint(url)?;
        Ok(Self {
            root: root.to_owned(),
            project: project.to_owned(),
            name: name.to_owned(),
            url: url.clone(),
            reference: Uuid::new_v4().to_string(),
            enabled: *enabled,
        })
    }

    fn signed(&self) -> Server {
        Server {
            enabled: self.enabled,
            transport: Transport::OAuth {
                url: self.url.clone(),
                grant: self.reference.clone(),
            },
        }
    }

    fn authorized(&self, acp: bool) -> Result<()> {
        policy::current().require(Capability::McpGateway)?;
        let table = Config::read(&self.root)?.effective(Some(&self.project));
        if !self.enabled
            || table.servers.get(&self.name) != Some(&self.signed())
            || (acp && !table.allow_acp_servers)
        {
            return Err(STALE.into());
        }
        Ok(())
    }

    fn install(&self, grant: &Grant, active: impl Fn() -> bool) -> Result<()> {
        let _locked = COMMIT.lock().map_err(|_| LOCKED)?;
        if !active() {
            return Err(auth::CANCELLED.into());
        }
        let expected = Config::read(&self.root)?;
        let current = Self::from_profile(&self.root, &self.project, &self.name, &expected)?;
        if current.url != self.url || current.enabled != self.enabled || grant.resource != self.url
        {
            return Err(STALE.into());
        }
        let mut config = expected.clone();
        config.put(Some(&self.project), self.name.clone(), self.signed());
        config.validate()?;
        self.store(grant)?;
        // Keychain can wait for the owner. Never overwrite a later change or a cancellation.
        let Ok(_profile) = lock_settings(&self.root, &expected) else {
            self.forget()?;
            return Err(STALE.into());
        };
        if !active() {
            self.forget()?;
            return Err(STALE.into());
        }
        if let Err(error) = config.write(&self.root) {
            self.forget()?;
            return Err(error);
        }
        Ok(())
    }

    fn access(&self, acp: bool) -> Result<Grant> {
        let _locked = COMMIT.lock().map_err(|_| LOCKED)?;
        self.authorized(acp)?;
        let mut grant = self.load()?;
        let now = jiff::Timestamp::now().as_second();
        if grant.expires_at.is_some_and(|when| when <= now + 60) && !grant.refresh_token.is_empty()
        {
            let refresh = zeroize::Zeroizing::new(grant.refresh_token.clone());
            if let Err(error) =
                grant.exchange(&[("grant_type", "refresh_token"), ("refresh_token", &refresh)])
            {
                if error == SIGN_IN {
                    self.forget()?;
                }
                return Err(error);
            }
            self.authorized(acp)?;
            self.store(&grant)?;
        }
        if grant.expires_at.is_some_and(|when| when <= now) {
            return Err(SIGN_IN.into());
        }
        Ok(grant)
    }

    // A 401 can arrive after another session already rotated the grant.
    // Leave that newer token alone and never replay the rejected tool call.
    fn rejected(&self, acp: bool, token: &str) -> Result<()> {
        let _locked = COMMIT.lock().map_err(|_| LOCKED)?;
        self.authorized(acp)?;
        let mut stored = self.load()?;
        if stored.access_token != token {
            return Ok(());
        }
        if stored.refresh_token.is_empty() {
            return self.forget();
        }
        stored.expires_at = Some(0);
        self.store(&stored)
    }
}

// The linked desktop and agent host are separate processes. Lock the directory
// because an atomic save replaces the inode of tools.json.
pub(crate) fn lock_settings(root: &Path, expected: &Config) -> Result<ProfileLock> {
    let profile = File::open(root).map_err(|_| STALE)?;
    let profile = ProfileLock::acquire(profile).map_err(|_| STALE)?;
    if Config::read(root)? != *expected {
        return Err(STALE.into());
    }
    Ok(profile)
}

/// Only local Tools administration can add or replace a signed-in server.
/// Deleting an override must delete its secret even when the base server survives.
pub fn save(root: &Path, expected: &Config, next: &Config) -> Result<()> {
    let _locked = COMMIT.lock().map_err(|_| LOCKED)?;
    let _profile = lock_settings(root, expected)?;
    next.validate()?;
    for (project, settings) in &expected.project_settings_overrides {
        for (name, server) in &settings.mcp_servers {
            let Transport::OAuth { url, grant } = &server.transport else {
                continue;
            };
            let kept = next
                .project_settings_overrides
                .get(project)
                .and_then(|p| p.mcp_servers.get(name))
                .is_some_and(|new| new.transport == server.transport);
            if !kept {
                Target {
                    root: root.to_owned(),
                    project: project.clone(),
                    name: name.clone(),
                    url: url.clone(),
                    reference: grant.clone(),
                    enabled: server.enabled,
                }
                .forget()?;
            }
        }
    }
    next.write(root)
}
