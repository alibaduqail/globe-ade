//! The direct client's interactive MCP tools are a separate, explicit grant.
//! No provider sessions, desktop sign-ins, global servers, or client URLs.
use super::{endpoint, messages, wire};
use globe_core::{
    policy::{self, Capability},
    runtime::servers::{Config, Transport},
};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use ureq::{Agent, http::HeaderValue};
use uuid::Uuid;
use zeroize::Zeroizing;

const PROTOCOL: &str = "2025-11-25";
const TIMEOUT: Duration = Duration::from_secs(12);
const MAX_PAGES: usize = 4;
const MIME: &str = "text/html;profile=mcp-app";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Denied,
    Unavailable,
    Invalid,
    Stale,
    Uncertain,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Eq, PartialEq)]
pub struct Server {
    pub name: String,
    pub origin: String,
    url: String,
}

/// No endpoint, including a loopback one, is contacted on discovery. Listing
/// global settings here would silently enlarge every project grant.
pub fn servers(root: &Path, project: &str) -> Result<Vec<Server>> {
    let policy = policy::current();
    if !policy.allows(Capability::Remote) || !policy.allows(Capability::McpGateway) {
        return Err(Error::Denied);
    }
    let mut config = Config::read(root).map_err(|_| Error::Unavailable)?;
    let Some(settings) = config.project_settings_overrides.remove(project) else {
        return Ok(Vec::new());
    };
    Ok(settings
        .mcp_servers
        .into_iter()
        .filter_map(|(name, server)| {
            let Transport::Http { url, headers } = server.transport else {
                return None;
            };
            if !server.enabled || !headers.is_empty() {
                return None;
            }
            let origin = endpoint(&url).ok()?.origin().ascii_serialization();
            Some(Server { name, origin, url })
        })
        .collect())
}

#[derive(Clone)]
pub struct Tool {
    pub name: String,
    pub title: String,
    pub uri: String,
    pub read_only: bool,
    pub schema: Value,
}

fn name(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_-.".contains(&ch))
}

impl Tool {
    fn parse(tool: &Value) -> Option<Self> {
        let ui = &tool["_meta"]["ui"];
        if let Some(visibility) = ui.get("visibility")
            && !visibility.as_array()?.iter().any(|v| v == "app")
        {
            return None;
        }
        let tool_name = tool["name"].as_str().filter(|s| name(s))?;
        let uri = ui
            .get("resourceUri")
            .or_else(|| tool["_meta"].get("ui/resourceUri"))?
            .as_str()?;
        let schema = &tool["inputSchema"];
        if !uri.starts_with("ui://")
            || uri.len() > 1024
            || uri.len() == 5
            || uri.chars().any(|ch| ch.is_control() || ch.is_whitespace())
            || !schema.is_object()
            || schema.to_string().len() > 32 * 1024
        {
            return None;
        }
        let title = tool["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .unwrap_or(tool_name);
        Some(Self {
            name: tool_name.to_owned(),
            title: title.to_owned(),
            uri: uri.to_owned(),
            read_only: tool["annotations"]["readOnlyHint"] == true,
            schema: schema.clone(),
        })
    }
}

/// A short-lived Streamable HTTP session pinned to one operator-configured
/// endpoint. The session header and endpoint path never reach a paired client.
pub struct Connection {
    server: Server,
    agent: Agent,
    session: Option<Zeroizing<String>>,
    version: Option<String>,
}

impl Connection {
    pub fn server(&self) -> &Server {
        &self.server
    }

    pub fn discover(server: Server, active: impl Fn() -> bool) -> Result<(Self, Vec<Tool>)> {
        let agent = wire::client(&server.url).map_err(|_| Error::Denied)?;
        let mut client = Self {
            server,
            agent,
            session: None,
            version: None,
        };
        let init = client.request(
            "initialize",
            json!({
                "protocolVersion":PROTOCOL,
                "capabilities":{"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":[MIME]}}},
                "clientInfo":{"name":"globe-ade","version":env!("CARGO_PKG_VERSION")}
            }),
            &active,
        )?;
        let version = init["protocolVersion"].as_str().ok_or(Error::Invalid)?;
        if !matches!(version, PROTOCOL | "2025-06-18" | "2025-03-26")
            || !init["capabilities"]["tools"].is_object()
        {
            return Err(Error::Invalid);
        }
        client.version = Some(version.to_owned());
        client.request("notifications/initialized", json!({}), &active)?;
        let mut apps = Vec::new();
        let mut params = json!({});
        for _ in 0..MAX_PAGES {
            let list = client.request("tools/list", params, &active)?;
            let tools = list["tools"].as_array().ok_or(Error::Invalid)?;
            for row in tools {
                if let Some(tool) = Tool::parse(row) {
                    if apps.iter().any(|t: &Tool| t.name == tool.name) {
                        return Err(Error::Invalid);
                    }
                    apps.push(tool);
                    if apps.len() >= 32 {
                        return Ok((client, apps));
                    }
                }
            }
            let Some(cursor) = list["nextCursor"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1024)
            else {
                break;
            };
            params = json!({"cursor":cursor});
        }
        Ok((client, apps))
    }

    pub fn call(&mut self, tool: &Tool, args: Value, active: impl Fn() -> bool) -> Result<Value> {
        if !args.is_object() || args.to_string().len() > 64 * 1024 {
            return Err(Error::Invalid);
        }
        let mut result = self
            .request(
                "tools/call",
                json!({"name":tool.name,"arguments":args}),
                &active,
            )
            .map_err(|error| {
                if error == Error::Denied {
                    error
                } else {
                    Error::Uncertain
                }
            })?;
        if !result["content"].is_array() || result.to_string().len() > 512 * 1024 {
            return Err(Error::Uncertain);
        }
        if let Some(fields) = result.as_object_mut() {
            fields.retain(|key, _| {
                matches!(key.as_str(), "content" | "structuredContent" | "isError")
            });
        }
        Ok(result)
    }

    pub fn document(&mut self, tool: &Tool, active: impl Fn() -> bool) -> Result<String> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let result = self.request("resources/read", json!({"uri":tool.uri}), &active)?;
        let resource = result["contents"]
            .as_array()
            .and_then(|rows| {
                rows.iter().find(|r| {
                    r["uri"] == tool.uri
                        && r["mimeType"].as_str().is_some_and(|s| {
                            s.len() <= 128
                                && s.split_ascii_whitespace()
                                    .collect::<String>()
                                    .eq_ignore_ascii_case(MIME)
                        })
                })
            })
            .ok_or(Error::Invalid)?;
        const LIMIT: usize = 512 * 1024;
        let html = if let Some(text) = resource["text"].as_str().filter(|s| s.len() <= LIMIT) {
            text.to_owned()
        } else {
            let raw = resource["blob"]
                .as_str()
                .filter(|s| s.len() <= LIMIT.div_ceil(3) * 4)
                .ok_or(Error::Invalid)?;
            String::from_utf8(STANDARD.decode(raw).map_err(|_| Error::Invalid)?)
                .map_err(|_| Error::Invalid)?
        };
        if html.len() > LIMIT || html.trim().is_empty() || html.contains('\0') {
            return Err(Error::Invalid);
        }
        Ok(html)
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        active: &impl Fn() -> bool,
    ) -> Result<Value> {
        let notification = method == "notifications/initialized";
        let id = Value::String(Uuid::new_v4().to_string());
        let mut body = json!({"jsonrpc":"2.0","method":method,"params":params});
        if !notification {
            body["id"] = id.clone();
        }
        let mut request = wire::post(&self.agent, &self.server.url, Some(TIMEOUT))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(version) = &self.version {
            request = request.header("mcp-protocol-version", version.as_str());
        }
        if let Some(session) = &self.session {
            let mut value = HeaderValue::from_str(session).map_err(|_| Error::Invalid)?;
            value.set_sensitive(true);
            request = request.header("mcp-session-id", value);
        }
        if !active() {
            return Err(Error::Denied);
        }
        let mut response = request
            .send(body.to_string().as_bytes())
            .map_err(|_| Error::Unavailable)?;
        if let Some(header) = response.headers().get("mcp-session-id") {
            let key = header.to_str().map_err(|_| Error::Invalid)?;
            if key.is_empty() || key.len() > 1024 || !key.bytes().all(|c| c.is_ascii_graphic()) {
                return Err(Error::Invalid);
            }
            if method == "initialize" {
                self.session = Some(Zeroizing::new(key.into()));
            } else if self.session.as_ref().map(|value| value.as_str()) != Some(key) {
                return Err(Error::Stale);
            }
        }
        if notification && response.status().is_success() {
            return Ok(Value::Null);
        }
        if response.status().as_u16() != 200 {
            return Err(Error::Unavailable);
        }
        let stream = match response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.split(';').next())
        {
            Some("application/json") => false,
            Some("text/event-stream") => true,
            _ => return Err(Error::Invalid),
        };
        let secrets = self
            .session
            .as_ref()
            .map(|s| s.as_str())
            .into_iter()
            .collect::<Vec<_>>();
        let mut result = None;
        messages::decode(
            response.body_mut(),
            stream,
            Some(&id),
            &secrets,
            |message| {
                if message["id"] == id
                    && message["jsonrpc"] == "2.0"
                    && message.get("error").is_none()
                    && message.get("result").is_some()
                {
                    result = Some(message["result"].take());
                }
                Ok(())
            },
        )
        .map_err(|_| Error::Invalid)?;
        result.ok_or(Error::Unavailable)
    }
}
