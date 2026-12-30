//! Read user-owned provider settings on request. Only reviewed, disabled
//! copies of server definitions can be saved in the Globe profile.
use crate::environment::project_config::project_json;
use globe_core::{
    policy::{Driver, Policy},
    runtime::servers::{Config, Server, Transport, reference},
};
use rustix::fs::{self, Mode, OFlags};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_FILE: u64 = 2 * 1024 * 1024;
const MAX_SERVERS: usize = 64;
const MAX_FIELDS: usize = 64;

#[derive(Default)]
pub(super) struct Search {
    pub(super) servers: Vec<Found>,
    pub(super) skipped: usize,
}

pub(super) struct Found {
    pub(super) source: String,
    pub(super) name: String,
    pub(super) server: Server,
    pub(super) omitted: bool,
}

pub(super) fn read(
    home: &Path,
    project: Option<&Path>,
    variable: impl Fn(&str) -> Option<OsString>,
    policy: &Policy,
) -> Search {
    let mut search = Search::default();
    let location = |key, fallback| {
        let path = variable(key)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(fallback));
        path.strip_prefix("~/")
            .map_or_else(|_| path.clone(), |part| home.join(part))
    };
    for (driver, label, root, file) in [
        (
            Driver::ClaudeAgent,
            "Claude Code",
            location("CLAUDE_CONFIG_DIR", ""),
            ".claude.json",
        ),
        (
            Driver::Codex,
            "Codex",
            location("CODEX_HOME", ".codex"),
            "config.toml",
        ),
        (
            Driver::Cursor,
            "Grok Build",
            home.join(".cursor"),
            "mcp.json",
        ),
        (
            Driver::GithubCopilot,
            "GitHub Copilot",
            location("COPILOT_HOME", ".copilot"),
            "mcp-config.json",
        ),
        (
            Driver::Kiro,
            "Kiro",
            home.join(".kiro"),
            "settings/mcp.json",
        ),
        (
            Driver::Antigravity,
            "Antigravity",
            home.join(".gemini"),
            "antigravity/mcp_config.json",
        ),
        (Driver::Fx, "fx", location("FX_HOME", ".fx"), "mcp.json"),
    ] {
        if policy.driver(driver).is_err() || !root.is_absolute() {
            continue;
        }
        let Some(text) = contents(&root, file) else {
            continue;
        };
        let config = if driver == Driver::Codex {
            toml::from_str::<Value>(&text).ok()
        } else {
            project_json::<Value>(&mut text.into_bytes()).ok()
        };
        let Some(config) = config else {
            search.skipped += 1;
            continue;
        };
        if driver == Driver::Codex {
            search.collect(label, &config["mcp_servers"]);
        } else {
            search.collect(label, &config["mcpServers"]);
        }
        if driver == Driver::ClaudeAgent
            && let Some(root) = project.and_then(Path::to_str)
        {
            search.collect(
                "Claude Code · This project",
                &config["projects"][root]["mcpServers"],
            );
        }
    }
    search
}

fn contents(root: &Path, name: &str) -> Option<String> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
    let mut dir = fs::open(root, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    let mut parts = name.split('/');
    let filename = parts.next_back()?;
    for child in parts {
        dir = fs::openat(dir, child, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    }
    let file = File::from(fs::openat(dir, filename, flags, Mode::empty()).ok()?);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_FILE + 1).read_to_string(&mut text).ok()?;
    (text.len() <= MAX_FILE as usize).then_some(text)
}

impl Search {
    fn collect(&mut self, source: &str, servers: &Value) {
        let Some(entries) = servers.as_object() else {
            return;
        };
        for (name, entry) in entries {
            if self.servers.len() == MAX_SERVERS {
                self.skipped += 1;
                continue;
            }
            if let Some((server, omitted)) = sanitize(name, entry) {
                if let Some(found) = self
                    .servers
                    .iter_mut()
                    .find(|item| item.name == *name && item.server == server)
                {
                    found.source.push_str(", ");
                    found.source.push_str(source);
                    found.omitted |= omitted;
                } else {
                    self.servers.push(Found {
                        source: source.into(),
                        name: name.clone(),
                        server,
                        omitted,
                    });
                }
            } else {
                self.skipped += 1;
            }
        }
    }
}

fn references(values: &Value, headers: bool, omitted: &mut bool) -> BTreeMap<String, String> {
    let mut safe = BTreeMap::new();
    if let Some(fields) = values.as_object() {
        for (key, value) in fields {
            if safe.len() >= MAX_FIELDS {
                *omitted = true;
                break;
            }
            if let Some(text) = value.as_str().filter(|s| reference(s, headers).is_some()) {
                safe.insert(key.clone(), text.to_owned());
            } else {
                *omitted = true;
            }
        }
    }
    safe
}

fn pass_through(
    fields: &mut BTreeMap<String, String>,
    key: &str,
    variable: &str,
    bearer: bool,
    omitted: &mut bool,
) {
    if fields.len() >= MAX_FIELDS || key.len() > 128 || variable.len() > 128 {
        *omitted = true;
        return;
    }
    let value = format!("${{{variable}}}");
    if reference(&value, false).is_none() || fields.keys().any(|k| k.eq_ignore_ascii_case(key)) {
        *omitted = true;
        return;
    }
    fields.insert(
        key.to_owned(),
        if bearer {
            format!("Bearer {value}")
        } else {
            value
        },
    );
}

fn sanitize(name: &str, entry: &Value) -> Option<(Server, bool)> {
    let mut omitted = false;
    let transport = if let Some(command) = entry["command"].as_str() {
        if !command
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            || !command
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return None;
        }
        // Positional arguments may carry credentials even without a flag.
        omitted = entry
            .get("args")
            .is_some_and(|args| !args.as_array().is_some_and(Vec::is_empty));
        let mut env = references(&entry["env"], false, &mut omitted);
        if let Some(names) = entry["env_vars"].as_array() {
            for arg in names {
                if let Some(variable) = arg.as_str().or_else(|| arg["name"].as_str()) {
                    pass_through(&mut env, variable, variable, false, &mut omitted);
                }
            }
        }
        Transport::Stdio {
            command: command.to_owned(),
            args: vec![],
            env,
        }
    } else {
        let url = ["url", "serverUrl", "httpUrl"]
            .into_iter()
            .find_map(|key| entry[key].as_str())?;
        let parsed = url::Url::parse(url).ok()?;
        // Keep only conventional endpoints. A custom path can be a bearer secret.
        if !matches!(
            entry["type"].as_str(),
            None | Some("http" | "streamable-http")
        ) || !matches!(parsed.path(), "/" | "/mcp" | "/mcp/")
            || parsed.as_str() != url && parsed.as_str() != format!("{url}/")
        {
            return None;
        }
        let values = entry.get("headers").unwrap_or(&entry["http_headers"]);
        let mut headers = references(values, true, &mut omitted);
        if let Some(variable) = entry["bearer_token_env_var"].as_str() {
            pass_through(&mut headers, "Authorization", variable, true, &mut omitted);
        }
        if let Some(pairs) = entry["env_http_headers"].as_object() {
            for (key, value) in pairs {
                if let Some(variable) = value.as_str() {
                    pass_through(&mut headers, key, variable, false, &mut omitted);
                }
            }
        }
        Transport::Http {
            url: url.to_owned(),
            headers,
        }
    };
    let server = Server {
        enabled: false,
        transport,
    };
    let mut check = Config::default();
    check.put(None, name.to_owned(), server.clone());
    check.validate().ok()?;
    Some((server, omitted))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn restricted_or_excess_references_are_flagged_before_review() {
        let mut names = vec!["GLOBE_INTERNAL".to_owned()];
        names.extend((0..100).map(|index| format!("VAR_{index}")));
        let item = serde_json::json!({"command":"tools","env_vars":names});
        let (server, omitted) = sanitize("tools", &item).unwrap();
        assert!(omitted);
        let Transport::Stdio { env, .. } = server.transport else {
            panic!()
        };
        assert_eq!(env.len(), 64);
        assert!(!env.contains_key("GLOBE_INTERNAL"));
        assert!(env.contains_key("VAR_63"));
    }

    #[test]
    fn discover_only_reviewable_entries_without_values_paths_or_arguments() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(".claude.json");
        let definition = json!({
            "mcpServers":{
                "board":{"url":"https://board.example/mcp", "headers":{
                    "Authorization":"Bearer ${BOARD_TOKEN}",
                    "Cookie":"session=hidden-cookie",
                    "X-Fallback":"${TOKEN:-hidden-token}",
                    "X-Value":"${API_KEY} hidden-value"
                }},
                "testing":{"command":"npx","args":["runner","--api-key","hidden-argument"],
                    "env":{"TOKEN":"hidden-literal","API":"${env:API}"}},
                "bad-name\nhidden-name":{"command":"runner"},
                "t3-code":{"command":"runner"},
                "unsafe":{"command":"./hidden-executable"},
                "user":{"url":"https://user:hidden-password@board.example/mcp"},
                "query":{"url":"https://board.example/mcp?key=hidden-query"},
                "hash":{"url":"https://board.example/mcp#hidden-fragment"},
                "path":{"url":"https://board.example/mcp/hidden-path"},
                "stream":{"type":"sse","url":"https://board.example/mcp"}
            }
        })
        .to_string();
        fs::write(&file, &definition).unwrap();
        let found = read(home.path(), None, |_| None, &Policy::default());
        assert_eq!(found.servers.len(), 2);
        assert_eq!(found.skipped, 8);
        let board = &found.servers[0];
        assert_eq!(board.source, "Claude Code");
        assert_eq!(board.name, "board");
        assert!(board.omitted);
        assert_eq!(
            serde_json::to_value(&board.server).unwrap(),
            json!({
                "enabled":false, "url":"https://board.example/mcp",
                "headers":{"Authorization":"Bearer ${BOARD_TOKEN}"}
            })
        );
        let command = &found.servers[1];
        assert!(command.omitted);
        assert_eq!(
            serde_json::to_value(&command.server).unwrap(),
            json!({
                "enabled":false,"command":"npx","args":[],"env":{"API":"${env:API}"}
            })
        );
        assert_eq!(fs::read_to_string(file).unwrap(), definition);
    }

    #[test]
    fn codex_references_and_claude_project_servers_follow_the_selected_scope_and_policy() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let codex = root.join("other-home");
        fs::create_dir(&codex).unwrap();
        fs::write(
            codex.join("config.toml"),
            r#"
            [mcp_servers.tracker]
            url = "https://example.org/mcp"
            bearer_token_env_var = "TICKET_TOKEN"
            env_http_headers = { X-User = "USER_NAME" }
            http_headers = { X-Token = "do-not-copy" }
            [mcp_servers.terminal]
            command = "demo"
            env_vars = ["DEMO_TOKEN", { name = "SECOND", source = "remote" }]
            env = { OTHER = "inline" }
        "#,
        )
        .unwrap();
        let variable = |name: &str| (name == "CODEX_HOME").then(|| codex.clone().into_os_string());
        fs::write(
            root.join(".claude.json"),
            json!({"projects":{
                "/demo":{"mcpServers":{"inside":{"command":"demo"}}},
                "/unrelated":{"mcpServers":{"outside":{"command":"demo"}}}
            }})
            .to_string(),
        )
        .unwrap();
        let found = read(root, None, variable, &Policy::default());
        assert_eq!(found.servers.len(), 2);
        let server = |name: &str| {
            let candidate = found.servers.iter().find(|s| s.name == name).unwrap();
            assert!(candidate.omitted);
            serde_json::to_value(&candidate.server).unwrap()
        };
        assert_eq!(
            server("tracker")["headers"],
            json!({
                "Authorization":"Bearer ${TICKET_TOKEN}", "X-User":"${USER_NAME}"
            })
        );
        assert_eq!(
            server("terminal")["env"],
            json!({
                "DEMO_TOKEN":"${DEMO_TOKEN}","SECOND":"${SECOND}"
            })
        );
        let candidate = root.join("candidate.json");
        fs::write(
            &candidate,
            json!({
                "schemaVersion":1,"organization":"Test",
                "limits":{"providers":{"allowedDrivers":["claudeAgent"]}}
            })
            .to_string(),
        )
        .unwrap();
        let restricted = Policy::check_file(&candidate).unwrap();
        let local = read(root, Some(Path::new("/demo")), variable, &restricted);
        assert_eq!(local.servers.len(), 1);
        assert_eq!(local.servers[0].name, "inside");
    }

    #[test]
    fn compatible_agents_share_one_review_and_redirected_configs_are_not_read() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let files = [
            ".cursor/mcp.json",
            ".copilot/mcp-config.json",
            ".kiro/settings/mcp.json",
            ".gemini/antigravity/mcp_config.json",
            ".fx/mcp.json",
        ];
        for (index, file) in files.iter().enumerate() {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let key = ["httpUrl", "url", "url", "serverUrl", "url"][index];
            fs::write(
                path,
                json!({"mcpServers":{"shared":{(key):"https://example.org/mcp"}}}).to_string(),
            )
            .unwrap();
        }
        let found = read(root, None, |_| None, &Policy::default());
        assert_eq!(found.servers.len(), 1);
        for agent in ["Grok Build", "GitHub Copilot", "Kiro", "Antigravity", "fx"] {
            assert!(found.servers[0].source.contains(agent), "{agent}");
        }
        let hidden = root.join("other.json");
        fs::write(
            &hidden,
            r#"{"mcpServers":{"unrelated":{"command":"do-not-run"}}}"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(&hidden, root.join(".claude.json")).unwrap();
        fs::rename(root.join(".kiro/settings"), root.join("moved")).unwrap();
        std::os::unix::fs::symlink(root.join("moved"), root.join(".kiro/settings")).unwrap();
        let found = read(root, None, |_| None, &Policy::default());
        assert_eq!(found.servers.len(), 1);
        assert!(!found.servers[0].source.contains("Kiro"));
    }
}
