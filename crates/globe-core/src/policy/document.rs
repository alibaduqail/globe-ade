use super::{Driver, Permissions, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Mode {
    ApprovalRequired,
    AutoAcceptEdits,
    Auto,
    FullAccess,
}

impl Mode {
    pub(super) fn permissions(self) -> Permissions {
        match self {
            Self::ApprovalRequired => Permissions::Manual,
            Self::AutoAcceptEdits => Permissions::Edits,
            Self::Auto => Permissions::Auto,
            Self::FullAccess => Permissions::Bypass,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "Supervised",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }
}

impl From<Permissions> for Mode {
    fn from(value: Permissions) -> Self {
        match value {
            Permissions::Plan | Permissions::Manual => Self::ApprovalRequired,
            Permissions::Edits => Self::AutoAcceptEdits,
            Permissions::Auto => Self::Auto,
            Permissions::Bypass => Self::FullAccess,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Setting<T> {
    pub value: T,
    pub locked: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Settings {
    pub default_runtime_mode: Option<Setting<Mode>>,
    pub enable_agent_browser_access: Option<Setting<bool>>,
    pub linked_environments_enabled: Option<Setting<bool>>,
    pub mcp_gateway_enabled: Option<Setting<bool>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Client {
    Desktop,
    LocalBrowser,
    Remote,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum UpdateMode {
    Auto,
    Off,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Updates {
    pub mode: UpdateMode,
    pub allow_nightly: Option<bool>,
    pub feed_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Variable {
    pub name: String,
    pub value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Instance {
    pub locked: bool,
    pub binary_path: Option<PathBuf>,
    pub launch_args: Option<String>,
    #[serde(default)]
    pub environment: Vec<Variable>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Providers {
    pub allowed_drivers: Option<Vec<Driver>>,
    #[serde(default)]
    pub instances: BTreeMap<Driver, Instance>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Limits {
    pub max_runtime_mode: Option<Mode>,
    pub clients: Option<Vec<Client>>,
    pub connect: Option<bool>,
    pub linked_environments: Option<bool>,
    pub webhook_tasks: Option<bool>,
    pub browser_cookie_import: Option<bool>,
    pub preview_tunnel: Option<bool>,
    pub worktree_layout_commands: Option<bool>,
    pub telemetry: Option<bool>,
    pub mcp_gateway: Option<bool>,
    #[serde(default)]
    pub providers: Providers,
    pub updates: Option<Updates>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Document {
    pub schema_version: u64,
    pub organization: String,
    pub support_url: Option<String>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub limits: Limits,
}

fn check_list<T: Ord>(list: &Option<Vec<T>>) -> Result<()> {
    if let Some(values) = list
        && (values.is_empty()
            || values
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != values.len())
    {
        return Err("Clients and allowedDrivers must be nonempty lists without duplicates.".into());
    }
    Ok(())
}

impl Document {
    pub(super) fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            return Err("Globe supports managed policy schemaVersion 1.".into());
        }
        let name = &self.organization;
        if name.trim() != name
            || name.is_empty()
            || name.len() > 256
            || name.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return Err("Use a short, nonempty organization name.".into());
        }
        if let Some(url) = &self.support_url
            && (url.len() > 2048
                || url.chars().any(char::is_whitespace)
                || !Url::parse(url).is_ok_and(|u| {
                    u.scheme() == "https"
                        && u.has_host()
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none()
                }))
        {
            return Err(
                "Use a public HTTPS supportUrl without credentials, query parameters or fragments."
                    .into(),
            );
        }
        let limits = &self.limits;
        check_list(&limits.clients)?;
        check_list(&limits.providers.allowed_drivers)?;
        if let (Some(default), Some(cap)) =
            (&self.settings.default_runtime_mode, limits.max_runtime_mode)
            && default.value > cap
        {
            return Err("defaultRuntimeMode cannot exceed maxRuntimeMode.".into());
        }
        if limits
            .updates
            .as_ref()
            .is_some_and(|u| u.feed_url.is_some())
        {
            return Err("Custom update feeds are unsupported in Globe.".into());
        }
        for setting in [
            &self.settings.enable_agent_browser_access,
            &self.settings.linked_environments_enabled,
            &self.settings.mcp_gateway_enabled,
        ]
        .into_iter()
        .flatten()
        {
            if !setting.locked || setting.value {
                return Err("Only the locked false setting is supported for browser access, links and gateway access.".into());
            }
        }
        self.limits.providers.validate()
    }
}
