//! Tools explicitly configured for this native profile. No server, skill,
//! environment value or launch argument is read from a checkout.
use crate::login_shell;
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Write},
    num::NonZeroU16,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub const FILE: &str = "tools.json";
const LIMIT: u64 = 512 * 1024;

/// The stdio helper gets one server key, never the thread's agent-tool session.
pub struct StdioRoute {
    pub port: NonZeroU16,
    pub key: uuid::Uuid,
}

impl StdioRoute {
    pub const FLAG: &str = "--gateway-stdio";
    pub(super) const PORT: &str = "GLOBE_MCP_PORT";
    pub(super) const ROUTE: &str = "GLOBE_MCP_ROUTE";

    fn parse(port: u16, key: &str) -> Option<Self> {
        let port = NonZeroU16::new(port)?;
        let id = uuid::Uuid::parse_str(key).ok()?;
        (id.get_version_num() == 4 && id.simple().to_string() == key)
            .then_some(Self { port, key: id })
    }

    pub fn from_env() -> Option<Self> {
        let port = std::env::var(Self::PORT).ok()?.parse().ok()?;
        Self::parse(port, &std::env::var(Self::ROUTE).ok()?)
    }

    fn project(&self, name: &str, bridge: &super::Bridge) -> Option<Value> {
        if !bridge.command.is_absolute() || bridge.board() {
            return None;
        }
        Some(json!({
            "name":name, "command":bridge.command.to_str()?,
            "args":["mcp",Self::FLAG],
            "env":[{"name":Self::PORT,"value":self.port.to_string()},
                   {"name":Self::ROUTE,"value":self.key.simple().to_string()}],
        }))
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub mcp_servers: BTreeMap<String, Server>,
    pub disabled_skills: BTreeSet<String>,
    pub project_settings_overrides: BTreeMap<String, Project>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Project {
    pub mcp_servers: BTreeMap<String, Server>,
    pub disabled_skills: BTreeMap<String, bool>,
    pub allow_acp_servers: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(flatten)]
    pub transport: Transport,
}

fn enabled() -> bool {
    true
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Transport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
    OAuth {
        url: String,
        #[serde(rename = "oauthGrant")]
        grant: String,
    },
    Inherit {},
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Effective {
    pub servers: BTreeMap<String, Server>,
    pub disabled_skills: BTreeSet<String>,
    pub allow_acp_servers: bool,
    project: Option<PathBuf>,
    gateway: Option<(u16, BTreeMap<String, String>)>,
}

impl Effective {
    pub fn bind_gateway(&mut self, port: u16, routes: BTreeMap<String, String>) {
        self.gateway = Some((port, routes));
    }
}

impl std::fmt::Debug for Effective {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tools")
            .field("servers", &self.servers.len())
            .field("hidden", &self.disabled_skills.len())
            .finish()
    }
}

impl Config {
    pub fn allow_acp(&mut self, id: &str, allow: bool) {
        self.project_settings_overrides
            .entry(id.to_owned())
            .or_default()
            .allow_acp_servers = allow;
        self.prune();
    }

    pub fn put(&mut self, project: Option<&str>, name: String, server: Server) {
        match project {
            Some(id) => {
                &mut self
                    .project_settings_overrides
                    .entry(id.to_owned())
                    .or_default()
                    .mcp_servers
            }
            None => &mut self.mcp_servers,
        }
        .insert(name, server);
    }

    pub fn remove(&mut self, project: Option<&str>, name: &str) {
        if let Some(id) = project {
            if let Some(custom) = self.project_settings_overrides.get_mut(id) {
                custom.mcp_servers.remove(name);
            }
        } else {
            self.mcp_servers.remove(name);
            for custom in self.project_settings_overrides.values_mut() {
                if matches!(
                    custom.mcp_servers.get(name).map(|s| &s.transport),
                    Some(Transport::Inherit {})
                ) {
                    custom.mcp_servers.remove(name);
                }
            }
        }
        self.prune();
    }

    pub fn enable(&mut self, project: Option<&str>, name: &str, enabled: bool) {
        if let Some(id) = project {
            if let Some(local) = self
                .project_settings_overrides
                .get_mut(id)
                .and_then(|p| p.mcp_servers.get_mut(name))
                && !matches!(local.transport, Transport::Inherit {})
            {
                local.enabled = enabled;
            } else if let Some(base) = self.mcp_servers.get(name) {
                if base.enabled == enabled {
                    self.remove(project, name);
                } else {
                    self.put(
                        project,
                        name.to_owned(),
                        Server {
                            enabled,
                            transport: Transport::Inherit {},
                        },
                    );
                }
            }
        } else if let Some(base) = self.mcp_servers.get_mut(name) {
            base.enabled = enabled;
        }
    }

    pub fn hide_skill(
        &mut self,
        project: Option<&str>,
        name: &str,
        hide: bool,
    ) -> Result<(), String> {
        validate_skill(name)?;
        if let Some(id) = project {
            let configured = self
                .project_settings_overrides
                .entry(id.to_owned())
                .or_default();
            configured
                .disabled_skills
                .retain(|n, _| !n.eq_ignore_ascii_case(name));
            if self
                .disabled_skills
                .iter()
                .any(|n| n.eq_ignore_ascii_case(name))
                != hide
            {
                configured.disabled_skills.insert(name.to_owned(), hide);
            }
            self.prune();
        } else {
            self.disabled_skills
                .retain(|n| !n.eq_ignore_ascii_case(name));
            if hide {
                self.disabled_skills.insert(name.to_owned());
            }
        }
        Ok(())
    }

    fn prune(&mut self) {
        self.project_settings_overrides.retain(|_, v| {
            v.allow_acp_servers || !v.mcp_servers.is_empty() || !v.disabled_skills.is_empty()
        });
    }

    pub fn read(root: &Path) -> Result<Self, String> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = match rustix::fs::open(root.join(FILE), flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(Self::default()),
            Err(_) => return Err("Could not open tools.json in the Globe data folder.".into()),
        };
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
        {
            return Err("tools.json must be a regular file up to 512 KB.".into());
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Could not read tools.json.")?;
        if bytes.len() > LIMIT as usize {
            return Err("tools.json exceeds 512 KB.".into());
        }
        let config: Self = serde_json::from_slice(&bytes)
            .map_err(|_| "Check the JSON and server definitions in tools.json.")?;
        config.validate()?;
        Ok(config)
    }

    pub fn write(&self, root: &Path) -> Result<(), String> {
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|_| "Could not prepare tools.json.")?;
        if bytes.len() > LIMIT as usize {
            return Err("tools.json exceeds 512 KB.".into());
        }
        let failed = "Could not save tools.json. Check the Globe data folder.";
        std::fs::create_dir_all(root).map_err(|_| failed)?;
        let mut file = tempfile::NamedTempFile::new_in(root).map_err(|_| failed)?;
        file.write_all(&bytes).map_err(|_| failed)?;
        file.as_file().sync_all().map_err(|_| failed)?;
        file.persist(root.join(FILE)).map_err(|_| failed)?;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        let validate = |servers: &BTreeMap<String, Server>, project| {
            for (name, server) in servers {
                if name.len() > 48
                    || !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    || !name.bytes().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_')
                    })
                {
                    return Err("Start the server name with a lowercase letter. Use up to 48 lowercase letters, digits, hyphens or underscores.".into());
                }
                if matches!(name.as_str(), "globe" | "t3-code" | "t3-code-direct") {
                    return Err("This name is reserved for the app’s own tools.".into());
                }
                server.transport.validate(project)?;
            }
            Ok::<_, String>(())
        };
        validate(&self.mcp_servers, false)?;
        for skill in &self.disabled_skills {
            validate_skill(skill)?;
        }
        for project in self.project_settings_overrides.values() {
            validate(&project.mcp_servers, true)?;
            for skill in project.disabled_skills.keys() {
                validate_skill(skill)?;
            }
        }
        Ok(())
    }

    pub fn effective(&self, project: Option<&str>) -> Effective {
        let mut servers = self.mcp_servers.clone();
        let mut disabled_skills = self.disabled_skills.clone();
        let custom = project.and_then(|id| self.project_settings_overrides.get(id));
        if let Some(custom) = custom {
            for (name, server) in &custom.mcp_servers {
                if matches!(server.transport, Transport::Inherit {}) {
                    if let Some(inherited) = servers.get_mut(name) {
                        inherited.enabled = server.enabled;
                    }
                } else {
                    servers.insert(name.clone(), server.clone());
                }
            }
            for (name, disabled) in &custom.disabled_skills {
                disabled_skills.retain(|s| !s.eq_ignore_ascii_case(name));
                if *disabled {
                    disabled_skills.insert(name.clone());
                }
            }
        }
        Effective {
            servers,
            disabled_skills,
            allow_acp_servers: custom.is_some_and(|p| p.allow_acp_servers),
            project: None,
            gateway: None,
        }
    }

    pub fn for_session(&self, id: &str, project: &Path) -> Option<Effective> {
        let mut selected = self.effective(Some(id));
        selected.servers.retain(|_, server| server.enabled);
        if selected.servers.is_empty() && selected.disabled_skills.is_empty() {
            return None;
        }
        selected.project = Some(project.to_owned());
        Some(selected)
    }
}

pub fn validate_skill(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 180
        || name.starts_with(['$', '/'])
        || name.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("Enter one skill name without spaces, $ or a leading slash.".into());
    }
    Ok(())
}

fn variable(name: &str) -> bool {
    name.len() <= 128
        && name
            .as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !name.starts_with("GLOBE_")
        && !name.starts_with("ORBIT_")
        && !crate::credentials::reserved(name.as_ref())
}

pub fn reference(value: &str, header: bool) -> Option<(&str, &str)> {
    let prefix = if header && value.starts_with("Bearer ") {
        "Bearer "
    } else if header && value.starts_with("Basic ") {
        "Basic "
    } else {
        ""
    };
    let name = value[prefix.len()..]
        .strip_prefix("${")?
        .strip_suffix('}')?;
    let name = name.strip_prefix("env:").unwrap_or(name);
    variable(name).then_some((prefix, name))
}

impl Transport {
    fn validate(&self, project: bool) -> Result<(), String> {
        match self {
            Self::Stdio { command, args, env } => {
                if command.trim().is_empty()
                    || command.len() > 4096
                    || command.chars().any(char::is_control)
                    || (!Path::new(command).is_absolute()
                        && (command.contains('/') || command.chars().any(char::is_whitespace)))
                {
                    return Err("Use an installed executable name or an absolute path. Put arguments on separate lines.".into());
                }
                if args.len() > 64
                    || args
                        .iter()
                        .any(|arg| arg.len() > 4096 || arg.chars().any(char::is_control))
                {
                    return Err("Use up to 64 literal arguments, one per line.".into());
                }
                if args.iter().any(|arg| {
                    let lower = arg.to_ascii_lowercase();
                    let key = lower
                        .split('=')
                        .next()
                        .unwrap_or_default()
                        .trim_start_matches('-');
                    matches!(
                        key,
                        "token"
                            | "key"
                            | "api-key"
                            | "api_key"
                            | "password"
                            | "secret"
                            | "authorization"
                            | "bearer-token"
                    ) || lower.contains("bearer ")
                        || lower.contains("authorization:")
                }) {
                    return Err(
                        "Keep credentials out of arguments. Use an environment reference instead."
                            .into(),
                    );
                }
                if env.len() > 64
                    || env
                        .iter()
                        .any(|(key, value)| !variable(key) || reference(value, false).is_none())
                {
                    return Err("Use environment references such as KEY=${MY_KEY}. Globe does not save key values.".into());
                }
            }
            Self::Http { url, headers } => {
                let parsed =
                    url::Url::parse(url).map_err(|_| "Enter an HTTP or HTTPS server URL.")?;
                if !matches!(parsed.scheme(), "http" | "https")
                    || parsed.host().is_none()
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                    || parsed.query().is_some()
                    || parsed.fragment().is_some()
                    || url.chars().any(char::is_control)
                {
                    return Err(
                        "Use an HTTP or HTTPS URL without credentials, query or fragment.".into(),
                    );
                }
                let local = match parsed.host() {
                    Some(url::Host::Domain("localhost")) => true,
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    _ => false,
                };
                if parsed.scheme() == "http" && !local && !headers.is_empty() {
                    return Err("Use HTTPS to send headers to a remote server.".into());
                }
                if headers.len() > 64
                    || headers.iter().any(|(key, value)| {
                        key.is_empty()
                            || key.len() > 128
                            || !key
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                            || reference(value, true).is_none()
                    })
                {
                    return Err("Use header references such as Authorization=Bearer ${MY_TOKEN}. Globe does not save key values.".into());
                }
            }
            Self::OAuth { url, grant } => {
                if !project
                    || !uuid::Uuid::parse_str(grant)
                        .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == *grant)
                {
                    return Err(
                        "OAuth sign-ins belong to one project and need a valid grant.".into(),
                    );
                }
                Self::Http {
                    url: url.clone(),
                    headers: BTreeMap::new(),
                }
                .validate(false)?;
                let endpoint = url::Url::parse(url).map_err(|_| "Check the MCP server URL.")?;
                if endpoint.scheme() != "https"
                    && !matches!(
                        endpoint.host_str(),
                        Some("127.0.0.1" | "[::1]" | "localhost")
                    )
                {
                    return Err("Use HTTPS for MCP sign-in outside this computer.".into());
                }
            }
            Self::Inherit {} if !project => return Err("Choose a command or HTTP URL.".into()),
            Self::Inherit {} => {}
        }
        Ok(())
    }
}

fn expand(
    values: &BTreeMap<String, String>,
    headers: bool,
) -> Result<BTreeMap<String, String>, String> {
    let shell = login_shell::variables();
    values
        .iter()
        .map(|(key, expression)| {
            let (prefix, name) =
                reference(expression, headers).ok_or("Invalid environment reference.")?;
            let value = std::env::var(name)
                .ok()
                .or_else(|| {
                    shell
                        .as_ref()?
                        .iter()
                        .find(|(k, _)| k == name)?
                        .1
                        .to_str()
                        .map(str::to_owned)
                })
                .filter(|s| !s.is_empty() && s.len() <= 16_384 && !s.chars().any(char::is_control))
                .ok_or_else(|| {
                    format!("Set {name} in the environment before starting a session.")
                })?;
            Ok((key.clone(), format!("{prefix}{value}")))
        })
        .collect()
}

fn installed(command: &str, projects: &[&Path]) -> Result<String, String> {
    let path = if Path::new(command).is_absolute() {
        PathBuf::from(command)
    } else {
        login_shell::find(command).ok_or("Install the command or choose an absolute path.")?
    };
    let real = path
        .canonicalize()
        .map_err(|_| "The command is not installed.")?;
    if login_shell::in_project(&path, &real)
        || projects
            .iter()
            .any(|project| real.starts_with(project) || path.starts_with(project))
    {
        return Err("Choose a command installed outside the project.".into());
    }
    if !real
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    {
        return Err("Choose an executable file.".into());
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Choose a UTF-8 executable path.".into())
}

#[derive(Clone, Copy)]
pub(super) enum Client {
    Claude,
    Codex,
    Acp { http: bool },
}

fn pairs(values: BTreeMap<String, String>) -> Vec<Value> {
    values
        .into_iter()
        .map(|(name, value)| json!({"name":name,"value":value}))
        .collect()
}

impl Transport {
    /// Checks installation and variable availability without launching a process.
    pub fn check(&self, projects: &[&Path]) -> Result<(), String> {
        self.validate(matches!(self, Self::OAuth { .. }))?;
        match self {
            Self::Stdio { command, env, .. } => {
                installed(command, projects)?;
                expand(env, false)?;
            }
            Self::Http { headers, .. } => {
                expand(headers, true)?;
            }
            Self::OAuth { .. } => {
                crate::policy::current().require(crate::policy::Capability::McpGateway)?
            }
            Self::Inherit {} => {}
        }
        Ok(())
    }

    fn render(&self, name: &str, client: Client, projects: &[&Path]) -> Option<Value> {
        match self {
            Self::Stdio { command, args, env } => {
                let command = installed(command, projects).ok()?;
                let env = expand(env, false).ok()?;
                Some(match client {
                    Client::Claude => {
                        json!({"type":"stdio","command":command,"args":args,"env":env})
                    }
                    Client::Codex => json!({"command":command,"args":args,"env":env}),
                    Client::Acp { .. } => {
                        json!({"name":name,"command":command,"args":args,"env":pairs(env)})
                    }
                })
            }
            Self::Http { url, headers } => http(name, client, url, expand(headers, true).ok()?),
            Self::OAuth { .. } | Self::Inherit {} => None,
        }
    }
}

fn http(name: &str, client: Client, url: &str, headers: BTreeMap<String, String>) -> Option<Value> {
    Some(match client {
        Client::Claude => json!({"type":"http","url":url,"headers":headers}),
        Client::Codex => json!({"url":url,"http_headers":headers}),
        Client::Acp { http: true } => {
            json!({"type":"http","name":name,"url":url,"headers":pairs(headers)})
        }
        Client::Acp { http: false } => return None,
    })
}

impl super::Settings {
    /// A provider can quote its MCP configuration in a failed turn. Preserve the
    /// diagnostic while keeping credentials out of history and remote mirrors.
    pub(super) fn redact(&self, message: &mut String) {
        let mut hide = |value: &str| {
            if !value.is_empty() && message.contains(value) {
                *message = message.replace(value, "[redacted]");
            }
        };
        if let Some(bridge) = &self.bridge {
            for (_, value) in &bridge.env {
                hide(value);
            }
        }
        if let Some(tools) = &self.tools {
            if let Some((_, routes)) = &tools.gateway {
                for key in routes.values() {
                    hide(key);
                }
            }
            for server in tools.servers.values().filter(|s| s.enabled) {
                let expanded = match &server.transport {
                    Transport::Stdio { env, .. } => expand(env, false),
                    Transport::Http { headers, .. } => expand(headers, true),
                    Transport::OAuth { .. } | Transport::Inherit {} => continue,
                };
                if let Ok(values) = expanded {
                    for value in values.values() {
                        hide(
                            value
                                .strip_prefix("Bearer ")
                                .or_else(|| value.strip_prefix("Basic "))
                                .unwrap_or(value),
                        );
                    }
                }
            }
        }
    }

    pub(super) fn mcp_servers(&self, client: Client, cwd: &Path) -> Map<String, Value> {
        use super::{InteractionMode, Permissions};
        let Some(tools) = &self.tools else {
            return Map::new();
        };
        // External servers can change files outside a provider sandbox. ACP has
        // no host-controlled permission mode, so it requires its own opt-in.
        let allow = match client {
            Client::Acp { .. } => tools.allow_acp_servers,
            Client::Claude | Client::Codex => {
                !matches!(self.permissions, Permissions::Plan | Permissions::Manual)
            }
        };
        if !allow || self.interaction == InteractionMode::Plan {
            return Map::new();
        }
        let projects = [cwd, tools.project.as_deref().unwrap_or(cwd)];
        tools
            .servers
            .iter()
            .filter(|(name, server)| server.enabled && name.as_str() != "globe")
            .filter_map(|(name, server)| {
                let config = if matches!(server.transport, Transport::OAuth { .. }) {
                    let (port, routes) = tools.gateway.as_ref()?;
                    let session = routes.get(name)?;
                    crate::policy::current()
                        .require(crate::policy::Capability::McpGateway)
                        .ok()?;
                    if matches!(client, Client::Acp { http: false }) {
                        StdioRoute::parse(*port, session)?.project(name, self.bridge.as_ref()?)?
                    } else {
                        let target = format!("http://127.0.0.1:{port}/mcp/{name}");
                        http(
                            name,
                            client,
                            &target,
                            BTreeMap::from([("X-Orbit-Session".into(), session.clone())]),
                        )?
                    }
                } else {
                    server.transport.render(name, client, &projects)?
                };
                Some((name.clone(), config))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{Permissions, Settings};
    use std::sync::Arc;

    #[test]
    fn managed_servers_are_project_only_and_never_fall_back_to_direct_http() {
        let reference = uuid::Uuid::new_v4().to_string();
        let item = json!({"url":"https://external.example/mcp", "oauthGrant":reference});
        let config: Config = serde_json::from_value(json!({"projectSettingsOverrides":{
            "mine":{"mcpServers":{"service":item}}
        }}))
        .unwrap();
        config.validate().unwrap();
        let global: Config =
            serde_json::from_value(json!({"mcpServers":{"service":item}})).unwrap();
        assert!(global.validate().is_err());
        let cwd = Path::new("/example");
        assert!(config.for_session("other", cwd).is_none());
        let mut settings = Settings {
            permissions: Permissions::Auto,
            tools: Some(Arc::new(config.for_session("mine", cwd).unwrap())),
            ..Settings::default()
        };
        assert!(settings.mcp_servers(Client::Claude, cwd).is_empty());
        let tools = Arc::make_mut(settings.tools.as_mut().unwrap());
        tools.bind_gateway(
            23456,
            BTreeMap::from([("service".into(), "scoped-session-key".into())]),
        );
        let rendered = settings.mcp_servers(Client::Claude, cwd);
        assert_eq!(
            rendered["service"]["url"],
            "http://127.0.0.1:23456/mcp/service"
        );
        assert_eq!(
            rendered["service"]["headers"]["X-Orbit-Session"],
            "scoped-session-key"
        );
        assert!(!rendered["service"].to_string().contains(&reference));
        assert!(!format!("{settings:?}").contains("scoped-session-key"));
        assert!(
            settings
                .mcp_servers(Client::Acp { http: true }, cwd)
                .is_empty()
        );
        let mut message = "server failure scoped-session-key".to_owned();
        settings.redact(&mut message);
        assert!(!message.contains("scoped-session-key"));
        settings.permissions = Permissions::Manual;
        assert!(settings.mcp_servers(Client::Codex, cwd).is_empty());
    }
}
