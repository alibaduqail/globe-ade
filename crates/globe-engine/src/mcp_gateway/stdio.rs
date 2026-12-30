//! A single ACP-launched process holds only the gateway's local session.
use super::{messages, wire};
use globe_core::{
    policy::{self, Capability},
    runtime::servers::StdioRoute,
};
use serde_json::Value;
use std::time::Duration;
use ureq::{
    Agent,
    http::{HeaderMap, HeaderValue},
};

const SESSION: &str = "mcp-session-id";
const VERSION: &str = "mcp-protocol-version";

pub struct Stdio {
    client: Agent,
    url: String,
    headers: HeaderMap,
}

impl Stdio {
    pub fn open() -> Option<Self> {
        policy::current().require(Capability::McpGateway).ok()?;
        let route = StdioRoute::from_env()?;
        let url = format!("http://127.0.0.1:{}/mcp-stdio", route.port);
        let mut key = HeaderValue::from_str(&route.key.simple().to_string()).ok()?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("x-orbit-session", key);
        Some(Self {
            client: wire::client(&url).ok()?,
            url,
            headers,
        })
    }

    /// Return only complete, matching messages. Never retry an uncertain delivery.
    pub fn forward(&mut self, frame: &Value) -> Option<Vec<u8>> {
        let (init, expected) = match envelope(frame)? {
            Envelope::Request("initialize", id) if !self.headers.contains_key(VERSION) => {
                (true, Some(id))
            }
            Envelope::Request("initialize", _) => return None,
            _ if !self.headers.contains_key(VERSION) => return None,
            Envelope::Request(_, id) => (false, Some(id)),
            Envelope::Notification | Envelope::Reply(_) => (false, None),
        };
        // The relay starts its own deadline after receiving the local request.
        let timeout = wire::wait_timeout(frame).map(|limit| limit + Duration::from_secs(5));
        let mut post = wire::post(&self.client, &self.url, timeout);
        post.headers_mut()?.extend(self.headers.clone());
        let mut response = post.send_json(frame).ok()?;
        let status = response.status().as_u16();
        if !matches!(status, 200 | 202 | 204) {
            return None;
        }
        if let Some(session) = response.headers().get(SESSION) {
            if self.headers.get(SESSION).is_some_and(|old| old != session) {
                return None;
            }
            let mut local = session.clone();
            local.set_sensitive(true);
            self.headers.insert(SESSION, local);
        }
        if status != 200 {
            return expected.is_none().then(Vec::new);
        }
        let stream = match response.headers().get("content-type")?.to_str().ok()? {
            "text/event-stream" => true,
            "application/json" => false,
            _ => return None,
        };
        let mut output = Vec::new();
        let mut pending = expected;
        messages::decode(response.body_mut(), stream, expected, &[], |message| {
            if let Envelope::Reply(id) = envelope(message).ok_or(502u16)? {
                if pending.take() != Some(id) {
                    return Err(502);
                }
                if init && let Some(result) = message.get("result") {
                    let version = result["protocolVersion"]
                        .as_str()
                        .and_then(wire::version)
                        .ok_or(502u16)?;
                    self.headers.insert(VERSION, version);
                }
            }
            serde_json::to_writer(&mut output, message).map_err(|_| 502u16)?;
            output.push(b'\n');
            Ok(())
        })
        .ok()?;
        pending.is_none().then_some(output)
    }
}

enum Envelope<'a> {
    Request(&'a str, &'a Value),
    Notification,
    Reply(&'a Value),
}

fn envelope(frame: &Value) -> Option<Envelope<'_>> {
    let id = frame.get("id");
    if frame["jsonrpc"] != "2.0" || id.is_some_and(|i| !i.is_string() && !i.is_i64() && !i.is_u64())
    {
        return None;
    }
    match (
        frame.get("method"),
        id,
        frame.get("result"),
        frame.get("error"),
    ) {
        (Some(method), Some(id), None, None) => Some(Envelope::Request(method.as_str()?, id)),
        (Some(method), None, None, None) if method.as_str()?.starts_with("notifications/") => {
            Some(Envelope::Notification)
        }
        (None, Some(id), Some(_), None) | (None, Some(id), None, Some(_)) => {
            Some(Envelope::Reply(id))
        }
        _ => None,
    }
}

impl Drop for Stdio {
    fn drop(&mut self) {
        if self.headers.contains_key(SESSION) {
            let mut delete = self.client.delete(&self.url);
            if let Some(headers) = delete.headers_mut() {
                *headers = std::mem::take(&mut self.headers);
                let _ = delete.call();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::wait_gateway;
    use super::*;
    use serde_json::json;

    #[test]
    fn thread_wait_over_stdio_and_relay_extends_only_that_request() {
        let temp = tempfile::tempdir().unwrap();
        let (gateway, key, worker) = wait_gateway(temp.path());
        let mut headers = HeaderMap::new();
        headers.insert("x-orbit-session", key.parse().unwrap());
        headers.insert(VERSION, HeaderValue::from_static("2025-06-18"));
        // An expired default reveals a missing per-request override without a 20s sleep.
        let mut bridge = Stdio {
            client: Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(Duration::ZERO))
                .build()
                .into(),
            url: format!("http://127.0.0.1:{}/mcp-stdio", gateway.port),
            headers,
        };
        let mut call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"t3_thread_wait","arguments":{"threadId":"thread"}
        }});
        for id in [1, 2] {
            call["id"] = json!(id);
            if id == 2 {
                call["params"]["arguments"]["timeoutMs"] = json!(45_000);
            }
            let bytes = bridge.forward(&call).unwrap();
            let reply: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(reply["id"], id);
            assert_eq!(reply["result"]["structuredContent"]["timedOut"], true);
            let list = json!({"jsonrpc":"2.0","id":"list","method":"tools/list"});
            assert!(bridge.forward(&list).is_none());
        }
        worker.join().unwrap();
    }
}
