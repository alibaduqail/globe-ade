//! A machine policy is read once, before starting any local service or GUI.
mod document;
mod load;
mod providers;

use crate::runtime::Permissions;
use document::{Client, Document, Mode, UpdateMode};
pub use providers::Driver;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{LazyLock, OnceLock},
};

type Result<T> = std::result::Result<T, String>;

static INSTALLED: OnceLock<Policy> = OnceLock::new();
static EMPTY: LazyLock<Policy> = LazyLock::new(Policy::default);

/// The Globe CLI initializes every GUI, host and headless entry before launch.
/// An embedded engine without a native application has no platform policy.
pub fn current() -> &'static Policy {
    INSTALLED.get().unwrap_or_else(|| &EMPTY)
}

pub fn initialize() -> Result<&'static Policy> {
    if let Some(policy) = INSTALLED.get() {
        return Ok(policy);
    }
    let policy = Policy::installed()?;
    Ok(INSTALLED.get_or_init(|| policy))
}

#[derive(Default)]
pub struct Policy {
    document: Document,
    source: Option<PathBuf>,
    fingerprint: Option<String>,
}

#[derive(Clone, Copy)]
pub enum Capability {
    Desktop,
    LocalBrowser,
    Remote,
    Connect,
    LinkedEnvironments,
    WebhookTasks,
    BrowserCookieImport,
    PreviewTunnel,
    WorktreeLayoutCommands,
    Telemetry,
    McpGateway,
    AgentBrowserAccess,
    Updates,
    Nightly,
}

impl Capability {
    const ALL: [Self; 14] = [
        Self::Desktop,
        Self::LocalBrowser,
        Self::Remote,
        Self::Connect,
        Self::LinkedEnvironments,
        Self::WebhookTasks,
        Self::BrowserCookieImport,
        Self::PreviewTunnel,
        Self::WorktreeLayoutCommands,
        Self::Telemetry,
        Self::McpGateway,
        Self::AgentBrowserAccess,
        Self::Updates,
        Self::Nightly,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::Desktop => "the desktop app",
            Self::LocalBrowser => "local browser access",
            Self::Remote => "remote access",
            Self::Connect => "T3 Connect",
            Self::LinkedEnvironments => "linked environments",
            Self::WebhookTasks => "webhook tasks",
            Self::BrowserCookieImport => "browser cookie import",
            Self::PreviewTunnel => "preview tunnels",
            Self::WorktreeLayoutCommands => "worktree layout commands",
            Self::Telemetry => "telemetry",
            Self::McpGateway => "the MCP gateway",
            Self::AgentBrowserAccess => "agent browser access",
            Self::Updates => "app updates",
            Self::Nightly => "nightly builds",
        }
    }
}

impl Policy {
    pub fn allows(&self, capability: Capability) -> bool {
        use Capability::*;
        let limits = &self.document.limits;
        let settings = &self.document.settings;
        let client = |kind| {
            limits
                .clients
                .as_ref()
                .is_none_or(|items| items.contains(&kind))
        };
        match capability {
            Desktop => client(Client::Desktop),
            LocalBrowser => client(Client::LocalBrowser),
            Remote => client(Client::Remote),
            Connect => client(Client::Remote) && limits.connect != Some(false),
            LinkedEnvironments => limits
                .linked_environments
                .unwrap_or(settings.linked_environments_enabled.is_none()),
            WebhookTasks => limits.webhook_tasks != Some(false),
            BrowserCookieImport => limits.browser_cookie_import != Some(false),
            PreviewTunnel => limits.preview_tunnel != Some(false),
            WorktreeLayoutCommands => limits.worktree_layout_commands != Some(false),
            Telemetry => limits.telemetry != Some(false),
            McpGateway => limits
                .mcp_gateway
                .unwrap_or(settings.mcp_gateway_enabled.is_none()),
            AgentBrowserAccess => settings.enable_agent_browser_access.is_none(),
            Updates => limits
                .updates
                .as_ref()
                .is_none_or(|u| u.mode != UpdateMode::Off),
            Nightly => limits
                .updates
                .as_ref()
                .is_none_or(|u| u.allow_nightly != Some(false)),
        }
    }

    fn denied(&self, name: &str) -> String {
        format!(
            "{} has disabled {name} on this computer.",
            self.document.organization
        )
    }

    pub fn require(&self, capability: Capability) -> Result<()> {
        self.allows(capability)
            .then_some(())
            .ok_or_else(|| self.denied(capability.label()))
    }

    pub fn default_mode(&self) -> Option<Permissions> {
        self.document
            .settings
            .default_runtime_mode
            .as_ref()
            .map(|s| s.value.permissions())
    }

    pub fn default_locked(&self) -> bool {
        self.document
            .settings
            .default_runtime_mode
            .as_ref()
            .is_some_and(|s| s.locked)
    }

    pub fn runtime_default(&self, saved: Option<Permissions>) -> Permissions {
        let selected = saved
            .filter(|_| !self.default_locked())
            .or_else(|| self.default_mode())
            .unwrap_or_default();
        match self.document.limits.max_runtime_mode {
            Some(cap) if Mode::from(selected) > cap => cap.permissions(),
            _ => selected,
        }
    }

    pub fn check_mode(&self, mode: Permissions) -> Result<()> {
        if let Some(limit) = self.document.limits.max_runtime_mode
            && Mode::from(mode) > limit
        {
            return Err(format!(
                "{} limits permissions to {}. Choose a lower mode before continuing.",
                self.document.organization,
                limit.label()
            ));
        }
        Ok(())
    }

    pub fn summary(&self) -> Value {
        let Some(source) = &self.source else {
            return json!({"managed":false});
        };
        let document = &self.document;
        let restrictions: Vec<_> = Capability::ALL
            .into_iter()
            .filter(|c| !self.allows(*c))
            .map(Capability::label)
            .collect();
        let pins: Vec<_> = document.limits.providers.instances.keys().collect();
        json!({
            "managed":true,"source":source.to_string_lossy(),"organization":document.organization,
            "supportUrl":document.support_url,"fingerprint":self.fingerprint,
            "maxRuntimeMode":document.limits.max_runtime_mode,
            "defaultRuntimeMode":document.settings.default_runtime_mode.as_ref().map(|setting|setting.value),
            "allowedDrivers":document.limits.providers.allowed_drivers,
            "managedDrivers":pins,"disabled":restrictions,
        })
    }
}

impl Policy {
    pub fn description(&self) -> Vec<String> {
        let Some(source) = &self.source else {
            return vec!["No managed policy is installed.".into()];
        };
        let document = &self.document;
        let mut lines = vec![
            format!("Managed by {}", document.organization),
            format!("Source · {}", source.display()),
            format!(
                "Native fingerprint · {}",
                self.fingerprint.as_deref().unwrap_or("unknown")
            ),
        ];
        if let Some(url) = &document.support_url {
            lines.push(format!("Support · {url}"));
        }
        if let Some(cap) = document.limits.max_runtime_mode {
            lines.push(format!("Maximum permissions · {}", cap.label()));
        }
        if let Some(default) = &document.settings.default_runtime_mode {
            lines.push(format!(
                "New threads · {}{}",
                default.value.label(),
                if default.locked {
                    " (locked default)"
                } else {
                    ""
                }
            ));
        }
        if let Some(drivers) = &document.limits.providers.allowed_drivers {
            let allowed = drivers
                .iter()
                .map(|d| d.name())
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("Allowed providers · {allowed}"));
            lines.push("Direct API text generators are disabled.".into());
        }
        for driver in document.limits.providers.instances.keys() {
            lines.push(format!("Managed launch settings · {}", driver.name()));
        }
        let blocked: Vec<_> = Capability::ALL
            .into_iter()
            .filter(|c| !self.allows(*c))
            .map(Capability::label)
            .collect();
        if !blocked.is_empty() {
            lines.push(format!("Disabled · {}", blocked.join(", ")));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{
        "schemaVersion":1,
        "organization":"Example Corp",
        "supportUrl":"https://it.example.com/t3",
        "settings":{
            "defaultRuntimeMode":{"value":"approval-required","locked":false},
            "enableAgentBrowserAccess":{"value":false,"locked":true}
        },
        "limits":{
            "maxRuntimeMode":"auto-accept-edits",
            "clients":["desktop","local-browser"],
            "telemetry":false,
            "providers":{"allowedDrivers":["claudeAgent","codex"]}
        }
    }"#;

    #[test]
    fn desktop_example_caps_existing_threads_and_denies_off_machine_clients() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("policy.json");
        let profile = root.path().join("managed.plist");
        let empty = Policy::discover(&file, Some(&profile)).unwrap();
        assert!(empty.allows(Capability::Remote));
        assert!(empty.check_mode(Permissions::Bypass).is_ok());
        std::fs::write(&file, EXAMPLE).unwrap();
        let policy = Policy::discover(&file, Some(&profile)).unwrap();
        assert_eq!(policy.default_mode(), Some(Permissions::Manual));
        assert!(!policy.default_locked());
        assert_eq!(
            policy.runtime_default(Some(Permissions::Bypass)),
            Permissions::Edits
        );
        assert_eq!(
            policy.runtime_default(Some(Permissions::Plan)),
            Permissions::Plan
        );
        for allowed in [Permissions::Plan, Permissions::Manual, Permissions::Edits] {
            policy.check_mode(allowed).unwrap();
        }
        for denied in [Permissions::Auto, Permissions::Bypass] {
            assert!(
                policy
                    .check_mode(denied)
                    .unwrap_err()
                    .contains("Example Corp")
            );
        }
        assert!(policy.allows(Capability::Desktop));
        assert!(policy.allows(Capability::LocalBrowser));
        for denied in [
            Capability::Remote,
            Capability::Connect,
            Capability::Telemetry,
            Capability::AgentBrowserAccess,
        ] {
            assert!(policy.require(denied).is_err());
        }
        assert!(policy.driver(Driver::Codex).is_ok());
        assert!(policy.driver(Driver::Kiro).is_err());
        assert!(policy.api_generator().is_err());
        std::fs::write(&profile, b"unreadable").unwrap();
        assert!(Policy::discover(&file, Some(&profile)).is_err());
    }

    #[test]
    fn a_locked_default_overrides_the_project_without_changing_the_maximum() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("policy.json");
        std::fs::write(
            &path,
            EXAMPLE.replace("\"locked\":false", "\"locked\":true"),
        )
        .unwrap();
        let policy = Policy::check_file(&path).unwrap();
        assert!(policy.default_locked());
        assert_eq!(
            policy.runtime_default(Some(Permissions::Edits)),
            Permissions::Manual
        );
        policy.check_mode(Permissions::Edits).unwrap();
        assert_eq!(Policy::default().runtime_default(None), Permissions::Manual);
    }

    #[test]
    fn unsupported_or_ambiguous_restrictions_block_loading_without_echoing_values() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("policy.json");
        for keys in [
            r#""settings":{"futureSetting":{"value":false,"locked":true}}"#,
            r#""limits":{"telemetry":false,"telemetry":true}"#,
            r#""limits":{"maxRuntimeMode":null}"#,
            r#""limits":{"updates":{"mode":"auto","feedUrl":"https://example.com/private"}}"#,
            r#""limits":{"providers":{"instances":{"codex":{"locked":true,"launchArgs":"--private"}}}}"#,
            r#""limits":{"providers":{"instances":{"codex":{"locked":true,"binaryPath":"private"}}}}"#,
            r#""limits":{"providers":{"instances":{"claudeAgent":{"locked":true,"environment":[{"name":"ANTHROPIC_API_KEY","value":"private"}]}}}}"#,
            r#""settings":{"defaultRuntimeMode":{"value":"full-access","locked":true}},"limits":{"maxRuntimeMode":"auto"}"#,
        ] {
            let text = format!(r#"{{"schemaVersion":1,"organization":"Org",{keys}}}"#);
            serde_json::from_str::<Value>(&text).unwrap();
            std::fs::write(&file, text).unwrap();
            let Err(why) = Policy::discover(&file, None) else {
                panic!("Accepted {keys}")
            };
            assert!(!why.contains("private"));
        }
    }

    #[test]
    fn a_missing_pin_never_falls_back_to_a_user_command_and_routing_survives_launch() {
        use std::{os::unix::fs::symlink, process::Command};

        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("policy.json");
        let executable = root.path().join("managed-claude");
        let document = json!({
            "schemaVersion": 1, "organization": "Example Corp",
            "limits":{"providers":{
                "allowedDrivers":["claudeAgent"],
                "instances":{"claudeAgent":{
                    "locked":true, "binaryPath":executable,
                    "environment":[{"name":"CLAUDE_CODE_USE_BEDROCK","value":"1"}]
                }}
            }}
        });
        std::fs::write(&file, document.to_string()).unwrap();
        let policy = Policy::check_file(&file).unwrap();
        let claude = Driver::ClaudeAgent;
        assert!(policy.program(claude).is_none());
        assert!(policy.program(Driver::Codex).is_none());
        assert!(policy.may_install(claude).is_err());
        assert!(
            policy
                .prepare(claude, &mut Command::new("/bin/sh"))
                .is_err()
        );
        symlink("/bin/sh", &executable).unwrap();
        let program = policy.program(claude).unwrap();
        assert_eq!(program, executable);
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("CLAUDE_CODE_USE_BEDROCK", "0")
            .args(["-c", "printf %s \"$CLAUDE_CODE_USE_BEDROCK\""]);
        policy.prepare(claude, &mut command).unwrap();
        assert_eq!(command.output().unwrap().stdout, b"1");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn managed_preferences_accept_one_policy_and_never_drop_a_second_limit() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("profile.plist");
        let document = json!({
            "schemaVersion":1, "organization":"Example Corp", "_manualProfile":true,
            "PayloadUUID":"example", "limits":{"clients":["desktop"]}
        });
        let forced = json!({"mcx_preference_settings": document});
        for valid in [document, json!({"Forced":[forced]})] {
            std::fs::write(&file, valid.to_string()).unwrap();
            let policy = Policy::check_file(&file).unwrap();
            assert!(policy.allows(Capability::Desktop));
            assert!(!policy.allows(Capability::Remote));
        }
        for invalid in [
            json!({"Forced":[forced,forced]}),
            json!({"Forced":[forced],"limits":{"telemetry":false}}),
            json!({"Forced":[{"mcx_preference_settings":forced["mcx_preference_settings"],"limits":{"telemetry":false}}]}),
            json!({"Forced":[1]}),
        ] {
            std::fs::write(&file, invalid.to_string()).unwrap();
            assert!(Policy::check_file(&file).is_err(), "{invalid}");
        }
    }
}
