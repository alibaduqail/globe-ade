//! Streamable HTTP with one response per request. This endpoint has a separate
//! audience and token store from T3 pairing and WebSocket tickets.
use super::{Error, Reply, Request, Response, Stream, encode, oauth};
use crate::{
    Access, Fault, Shared,
    auth::Store,
    connection::Uploading,
    gateway,
    outside::{BOTH, Consent, Form, Grant, Offer, OperatorPermission, READ, Review},
    uploads::agent,
};
use async_io::Timer;
use futures_lite::{AsyncReadExt, AsyncWriteExt, FutureExt};
use serde_json::{Value, json};
use std::{cell::Cell, sync::Arc};
use url::Url;

const DISCOVERY: &str = "/.well-known/oauth-protected-resource/mcp";
const METADATA: &str = "/.well-known/oauth-authorization-server";
const REGISTER: &str = "/oauth/mcp/register";
const APPROVE: &str = "/oauth/mcp/approve";
const TOKEN: &str = "/oauth/mcp/token";
const RESOURCE: &str = "/mcp";
const JSON: &str = "application/json";
const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
const MAX_REQUEST: usize = 1 << 20;
const MAX_FORM: usize = 16 << 10;

fn plain(status: &'static str, headers: String) -> Response {
    Response::Http(Reply {
        status,
        headers,
        content_type: JSON,
        body: String::new(),
    })
}

fn data(status: &'static str, value: Value) -> Result<Response, Error> {
    let body = encode(&value, 2 * MAX_REQUEST).map_err(|_| Error::Busy)?;
    Ok(Response::Http(Reply {
        status,
        headers: String::new(),
        content_type: JSON,
        body,
    }))
}

fn issue(code: &'static str) -> Result<Response, Error> {
    data("400 Bad Request", json!({"error":code}))
}

fn form(bytes: &[u8]) -> Result<Form, Error> {
    let mut fields = Form::new();
    for pair in std::str::from_utf8(bytes)
        .map_err(|_| Error::Bad)?
        .split('&')
    {
        let (key, value) = pair.split_once('=').ok_or(Error::Bad)?;
        let key = oauth::decode(key)?;
        if fields.len() >= 32 || fields.insert(key, oauth::decode(value)?).is_some() {
            return Err(Error::Bad);
        }
    }
    Ok(fields)
}

fn html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn review_page(review: Review, project: &str, managed: bool) -> Response {
    use OperatorPermission::{ContextMerge, ContextTransfers, InteractiveWidgets, WorkflowAuthor};
    let client = html(&review.client);
    let callback = html(&review.callback);
    let project = html(project);
    let id = review.id;
    let code_source = match review.offer {
        Offer::Extended(WorkflowAuthor) => {
            "the local <code>globe serve</code> command with <code>--workflow-author</code>"
        }
        Offer::Extended(ContextTransfers) => {
            "the local <code>globe serve</code> command with <code>--context-transfers</code>"
        }
        Offer::Extended(ContextMerge) => {
            "the local <code>globe serve</code> command with <code>--context-merge</code>"
        }
        _ => "Globe’s Local server settings or the command that started this server",
    };
    let managed_actions = if managed && matches!(review.offer, Offer::Operate | Offer::Extended(_))
    {
        let widgets = if matches!(review.offer, Offer::Extended(InteractiveWidgets)) {
            "<p>The app can create, replace and delete Home Screen widgets with interactive rows and buttons in supervised threads it starts with this grant. Buttons can open HTTPS links, offer prompts or run saved project tasks only when you tap them. Normal permissions still apply.</p>"
        } else {
            "<p>The app can create, replace and delete Home Screen widgets with text, gauges, lists and counters on supervised conversations in this project.</p>"
        };
        let extra = match review.offer {
            Offer::Extended(WorkflowAuthor) => {
                "<p>The app can define, inspect, delete and explicitly start its own workflow drafts in this project. Drafts last only while the app has write access with this grant. Saving a workflow does not start it. Drafts can only perform immediate local calculations. They cannot launch agents, wait for signals, use timers or run automatically.</p>"
            }
            Offer::Extended(ContextTransfers) => {
                "<p>The app can check transfer status and create idle text-only forks in this project. Only supervised conversations it starts with this grant are eligible. Forking does not start an agent or copy files. The app cannot merge a fork back into its original conversation.</p>"
            }
            Offer::Extended(ContextMerge) => {
                "<p>The app can check transfer status and create idle text-only forks in this project. Only supervised conversations it starts with this grant are eligible. The app can also stage a fork’s shareable text for its parent’s next prompt. The parent must be idle. Staging does not send the prompt, start an agent or merge Git changes.</p>"
            }
            _ => "",
        };
        format!(
            "{widgets}<p>On hosts limited to supervised access, it can start saved workflows in this project that only calculate values, sleep or wait for direct signals.</p>{extra}"
        )
    } else {
        String::new()
    };
    let supervised = !matches!(review.offer, Offer::Read)
        && !matches!(&review.offer, Offer::Receive(import) if import.patches);
    let (link, action) = match review.offer {
        Offer::Receive(import) if import.patches => (
            format!(
                r#"<p>This link can import idle conversation copies into this project from <code dir="ltr">{}</code>. Check the sender’s environment ID before allowing imports.</p><p>A copy can include a reviewed unified diff as an unsent draft. You can edit or discard it in Globe. This link cannot apply patches, change project files or start agents.</p>"#,
                html(&import.source)
            ),
            r#"<button name="choice" value="receive-patches">Allow read access and imports with patch drafts</button>"#,
        ),
        Offer::Receive(import) => (
            format!(
                r#"<p>This link can also import idle conversation copies into this project from <code dir="ltr">{}</code>. Copies can include an unsent draft for review in the destination desktop app. Importing starts no agent. Check the sender’s environment ID before allowing imports.</p>"#,
                html(&import.source)
            ),
            r#"<button name="choice" value="receive">Allow supervised turns and imports</button>"#,
        ),
        Offer::Operate | Offer::Extended(_) => (
            String::from(
                "<p>The app can upload files and pictures for supervised threads outside Plan mode. On hosts limited to supervised access, it can also cancel eligible workflows and send values to open workflow waits in this project.</p>",
            ),
            match review.offer {
                Offer::Extended(InteractiveWidgets) => {
                    r#"<button name="choice" value="interactive-widgets">Allow supervised turns and interactive widgets</button>"#
                }
                Offer::Extended(WorkflowAuthor) => {
                    r#"<button name="choice" value="workflow-author">Allow supervised turns and workflow authoring</button>"#
                }
                Offer::Extended(ContextTransfers) => {
                    r#"<button name="choice" value="context-transfers">Allow supervised turns and context transfers</button>"#
                }
                Offer::Extended(ContextMerge) => {
                    r#"<button name="choice" value="context-merge">Allow supervised turns, forks and staging text for the parent</button>"#
                }
                _ => r#"<button name="choice" value="operate">Allow supervised turns</button>"#,
            },
        ),
        Offer::Read => (String::new(), ""),
    };
    let more = if supervised {
        "<p>Supervised access also lets the app refresh built-in provider models, and start, message and stop agents in this project. Agent actions still require your normal approvals.</p>"
    } else {
        ""
    };
    // The page has no third-party assets or script. Client names are
    // unverified, so show the full registered callback before consent.
    let body = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Authorize an app · Globe ADE</title>
<style>
:root{{color-scheme:light dark;font:16px/1.5 -apple-system,BlinkMacSystemFont,system-ui,sans-serif}}
main{{max-width:34rem;margin:8vh auto;padding:1.5rem}}h1{{letter-spacing:-.035em;line-height:1.12}}
p,code{{overflow-wrap:anywhere}}label{{font-weight:600;display:block}}
input,button{{font:inherit;border:1px solid #8888;border-radius:.5rem;padding:.65rem .8rem}}
input{{box-sizing:border-box;width:100%;margin:.4rem 0}}button{{cursor:pointer;margin:.5rem .25rem 0 0}}
button[value=read]{{background:#1355ba;color:white}}small{{opacity:.8}}
</style></head><body><main>
<strong>Globe ADE</strong><h1>Connect an outside app</h1>
<p><bdi>{client}</bdi> wants to read conversations, Home Screen widgets, workflow status and project information in <strong><bdi>{project}</bdi></strong>.</p>
<p>The app can read sent messages in this project’s visible conversations even when agent history sharing is off. Your unsent drafts stay private.</p>
<p>Read access also includes this device’s saved theme colors and sidebar row layout when host policy allows it. Globe hides custom theme names and IDs. The app cannot change the appearance.</p>
<p>The app supplied its own name. Continue only if you started this request and recognize the return address.</p>
<code dir="ltr">{callback}</code>{more}{managed_actions}{link}
<p>Copy a one-use MCP code from {code_source}. Paste it here only. Access ends when sharing stops or after 30 days.</p>
<form method="post" action="{APPROVE}" autocomplete="off">
<input type="hidden" name="request" value="{id}">
<label for="invitation">One-use MCP code</label><input id="invitation" name="invitation" type="password" required autocomplete="off" spellcheck="false" minlength="64" maxlength="64">
<button name="choice" value="read">Allow read only</button>{action}
</form><form method="post" action="{APPROVE}"><input type="hidden" name="request" value="{id}"><button name="choice" value="cancel">Cancel</button></form>
</main></body></html>"#
    );
    Response::Http(Reply{status:"200 OK",headers:"Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'\r\nX-Frame-Options: DENY\r\n".into(), content_type:"text/html; charset=utf-8",body})
}

fn redirect(url: Url) -> Response {
    plain("303 See Other", format!("Location: {}\r\n", url.as_str()))
}

pub(super) fn accepts_body(path: &str) -> bool {
    matches!(path, REGISTER | APPROVE | TOKEN | RESOURCE) || path.starts_with(agent::PATH)
}

pub(super) fn matches_path(path: &str) -> bool {
    accepts_body(path)
        || matches!(
            path,
            DISCOVERY | METADATA | "/.well-known/oauth-protected-resource"
        )
        || path.starts_with("/oauth/mcp/authorize?")
}

impl Shared {
    pub(crate) fn mcp_origin(&self) -> String {
        self.public_origin
            .as_deref()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("http://127.0.0.1:{}", self.port))
    }
}

impl Request<'_> {
    pub(super) async fn mcp(
        &self,
        shared: &Shared,
        auth: &Store,
        socket: &mut Stream,
        rest: &[u8],
    ) -> Result<Response, Error> {
        if self.browser().is_some() {
            return Err(Error::Forbidden);
        }
        if let Some(token) = self.path.strip_prefix(agent::PATH) {
            return self.upload(shared, token, socket, rest).await;
        }
        let issuer = shared.mcp_origin();
        let resource = format!("{issuer}{RESOURCE}");
        let grants = &auth.outside;
        let scopes = if shared.access.operate { BOTH } else { READ };
        let scopes_list = scopes.split_ascii_whitespace().collect::<Vec<_>>();
        match (self.method, self.path) {
            ("GET", DISCOVERY | "/.well-known/oauth-protected-resource") => {
                Ok(Response::Json(json!({
                    "resource":resource,"resource_name":"Globe ADE","authorization_servers":[issuer],
                    "bearer_methods_supported":["header"],"scopes_supported":scopes_list
                })))
            }
            ("GET", METADATA) => Ok(Response::Json(json!({
                "issuer":issuer,"authorization_endpoint":format!("{issuer}/oauth/mcp/authorize"),
                "registration_endpoint":format!("{issuer}{REGISTER}"),"token_endpoint":format!("{issuer}{TOKEN}"),
                "scopes_supported":scopes_list,"response_types_supported":["code"],
                "grant_types_supported":["authorization_code","refresh_token"],"code_challenge_methods_supported":["S256"],
                "token_endpoint_auth_methods_supported":["none"]
            }))),
            ("POST", REGISTER) => {
                let body = self.read_entity(JSON, MAX_FORM, socket, rest).await?;
                match grants.register(serde_json::from_slice(&body).map_err(|_| Error::Bad)?) {
                    Ok(client) => data("201 Created", client),
                    Err(e) => issue(e),
                }
            }
            ("GET", path) if path.starts_with("/oauth/mcp/authorize?") => {
                let query = path.split_once('?').ok_or(Error::Bad)?.1;
                let request = form(query.as_bytes())?;
                match grants.begin(&resource, &request) {
                    Ok(review)
                        if !matches!(review.offer, Offer::Read) && !shared.access.operate =>
                    {
                        issue("invalid_scope")
                    }
                    Ok(review) => Ok(review_page(
                        review,
                        &shared.space().ok_or(Error::Forbidden)?.name,
                        shared.managed,
                    )),
                    Err(e) => issue(e),
                }
            }
            ("POST", APPROVE | TOKEN) => {
                if self.one("authorization")?.is_some() {
                    return issue("invalid_client");
                }
                if self.path == APPROVE && !self.same_site {
                    return Err(Error::Forbidden);
                }
                let bytes = self
                    .read_entity("application/x-www-form-urlencoded", MAX_FORM, socket, rest)
                    .await?;
                let fields = form(&bytes)?;
                if self.path == TOKEN {
                    return match grants.token(&resource, &fields) {
                        Ok(tokens) => Ok(Response::Json(tokens)),
                        Err(e) => issue(e),
                    };
                }
                let id = fields.get("request").ok_or(Error::Bad)?;
                let code = || {
                    fields
                        .get("invitation")
                        .map(String::as_str)
                        .ok_or(Error::Bad)
                };
                let managed_operator = shared.managed && shared.access.operate;
                let local_operator = managed_operator && shared.public_origin.is_none();
                let (code, consent) = match fields.get("choice").map(String::as_str) {
                    Some("read") => (Some(code()?), Consent::Read),
                    Some("operate") if shared.access.operate => (Some(code()?), Consent::Operate),
                    Some("interactive-widgets") if managed_operator => (
                        Some(code()?),
                        Consent::Extended(OperatorPermission::InteractiveWidgets),
                    ),
                    Some("workflow-author") if local_operator => (
                        Some(code()?),
                        Consent::Extended(OperatorPermission::WorkflowAuthor),
                    ),
                    Some("context-transfers") if local_operator => (
                        Some(code()?),
                        Consent::Extended(OperatorPermission::ContextTransfers),
                    ),
                    Some("context-merge") if local_operator => (
                        Some(code()?),
                        Consent::Extended(OperatorPermission::ContextMerge),
                    ),
                    Some("receive") if shared.access.operate => (Some(code()?), Consent::Receive),
                    Some("receive-patches") if shared.access.operate => {
                        (Some(code()?), Consent::ReceivePatches)
                    }
                    Some("cancel") => (None, Consent::Read),
                    _ => return Err(Error::Bad),
                };
                match grants.finish(id, code, consent) {
                    Ok(url) => Ok(redirect(url)),
                    Err(_) => Ok(Response::Http(Reply {
                        status: "400 Bad Request",
                        headers: String::new(),
                        content_type: "text/plain; charset=utf-8",
                        body: "The code expired, was already used, or does not allow that access. Restart sign-in from the app and use a new MCP code.".to_owned(),
                    })),
                }
            }
            ("POST" | "GET", RESOURCE) => {
                // Consume the bounded POST before checking the grant. A slow upload
                // must not outlive revocation, and a 401 must reach the sender.
                let body = if self.method == "POST" {
                    self.read_entity(JSON, MAX_REQUEST, socket, rest).await?
                } else {
                    Vec::new()
                };
                let grant = self
                    .one("authorization")?
                    .and_then(|v| v.split_once(' '))
                    .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                    .and_then(|(_, token)| grants.authenticate(token));
                let unauthorized = || {
                    Ok(plain(
                        "401 Unauthorized",
                        format!(
                            "WWW-Authenticate: Bearer resource_metadata=\"{issuer}{DISCOVERY}\", scope=\"{scopes}\"\r\n"
                        ),
                    ))
                };
                let Some(grant) = grant else {
                    return unauthorized();
                };
                if self.method == "GET" {
                    return Ok(plain("405 Method Not Allowed", "Allow: POST\r\n".into()));
                }
                if self
                    .one("mcp-protocol-version")?
                    .is_some_and(|version| !PROTOCOLS.contains(&version))
                {
                    return Err(Error::Bad);
                }
                let scope = Shared {
                    access: Access {
                        operate: grant.operate && shared.access.operate,
                        ..Default::default()
                    },
                    gateway: grant.session.clone(),
                    grant: Some(grant.clone()),
                    ..shared.clone()
                };
                let reply = rpc(&scope, &body, socket, &grant, self.waiting).await;
                if grant.live() { reply } else { unauthorized() }
            }
            _ => Err(Error::Missing),
        }
    }

    async fn upload(
        &self,
        shared: &Shared,
        token: &str,
        socket: &mut Stream,
        rest: &[u8],
    ) -> Result<Response, Error> {
        if self.method != "POST"
            || self.origin.is_some()
            || self.one("authorization")?.is_some()
            || self.one("content-encoding")?.is_some()
        {
            return Err(Error::Forbidden);
        }
        let length = self
            .one("content-length")?
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or(Error::Bad)?;
        let ticket = shared
            .upload_ticket(token, length)
            .ok_or(Error::Forbidden)?;
        let permit = Uploading::acquire(Arc::new(shared.clone())).ok_or(Error::Busy)?;
        let revoked = ticket.revoked.clone();
        let discarded = ticket.discarded.clone();
        let deadline = ticket.deadline;
        let receive = async {
            if let Some(expect) = self.one("expect")? {
                if !expect.eq_ignore_ascii_case("100-continue") {
                    return Err(Error::Bad);
                }
                socket
                    .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                    .await
                    .map_err(|_| Error::Bad)?;
            }
            let bytes = Self::read_body(socket, rest, length).await?;
            ticket
                .upload(shared, bytes, permit)
                .await
                .map_err(|fault| match fault {
                    Fault::Invalid => Error::Bad,
                    Fault::Busy => Error::Busy,
                    _ => Error::Forbidden,
                })?;
            Ok(plain("204 No Content", String::new()))
        };
        let cancelled = async {
            let _ = revoked.recv().or(discarded.recv()).await;
            Err(Error::Forbidden)
        };
        let expired = async {
            Timer::at(deadline).await;
            Err(Error::Forbidden)
        };
        cancelled.or(expired).or(receive).await
    }
}

fn failure(id: Value, code: i32, message: &'static str) -> Result<Response, Error> {
    data(
        "200 OK",
        json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
    )
}

fn tool_result(name: &str, value: Value) -> Value {
    // Each of the allowed 200,000 UTF-16 units can take three UTF-8 bytes.
    // Leave room for the wait envelope while bounding both MCP representations.
    let limit = if name == "t3_thread_wait" && value.get("output").is_some() {
        640 * 1024
    } else {
        MAX_REQUEST / 2
    };
    match encode(&value, limit) {
        Ok(text) => {
            let mut output = json!({"content":[{"type":"text","text":text}]});
            if value.is_object() {
                output["structuredContent"] = value;
            }
            output
        }
        Err(()) => {
            let message = if name == "t3_widget_list" {
                "Request fewer widgets with a smaller limit."
            } else {
                "Request a shorter range of messages."
            };
            json!({"isError":true,"content":[{"type":"text","text":message}]})
        }
    }
}

async fn rpc(
    shared: &Shared,
    body: &[u8],
    socket: &mut Stream,
    grant: &Grant,
    waiting: &Cell<bool>,
) -> Result<Response, Error> {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return failure(Value::Null, -32700, "Invalid JSON");
    };
    if req["jsonrpc"] != "2.0"
        || !req["method"].is_string()
        || req
            .get("id")
            .is_some_and(|v| !v.is_string() && !v.is_i64() && !v.is_u64())
    {
        return failure(Value::Null, -32600, "Invalid request");
    }
    // No request id means no operation, even for a well-formed tools/call.
    let Some(id) = req.get("id").cloned() else {
        return Ok(plain("202 Accepted", String::new()));
    };
    let params = &req["params"];
    let result = match req["method"].as_str() {
        Some("initialize") => {
            let version = params["protocolVersion"]
                .as_str()
                .filter(|v| PROTOCOLS.contains(v))
                .unwrap_or(PROTOCOLS[0]);
            json!({"protocolVersion":version, "capabilities":{"tools":{}},
                "serverInfo":{"name":"globe-ade","title":"Globe ADE","version":env!("CARGO_PKG_VERSION")}})
        }
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools":gateway::catalog(shared)}),
        Some("tools/call") => {
            let Some(name) = params["name"].as_str() else {
                return failure(id, -32602, "Expected a tool name");
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !args.is_object() {
                return failure(id, -32602, "Expected an argument object");
            }
            let wait = name == "t3_thread_wait";
            let refresh = name == "orchestrator_capabilities" && args["refresh"] == true;
            let workflow_control = name == "t3_workflow" && gateway::workflow_control(&args);
            let call = gateway::call(shared, name, args);
            let reply = if wait
                || refresh
                || workflow_control
                || matches!(
                    name,
                    "t3_thread_import"
                        | "t3_thread_transfer"
                        | "t3_widget_set"
                        | "t3_widget_delete"
                        | "t3_attachment_prepare_upload"
                        | "t3_attachment_discard"
                        | "t3_thread_send_attachments"
                ) {
                // The body is complete and we serve one request per connection.
                // EOF, a read error or pipelined bytes all cancel the operation.
                let disconnected = async {
                    let _ = socket.read(&mut [0]).await;
                    Err(Error::Bad)
                };
                let revoked = async {
                    let _ = grant.revoked.recv().await;
                    Err(Error::Unauthorized("invalid_credential"))
                };
                let expired = async {
                    Timer::at(grant.expiry.deadline).await;
                    Err(Error::Unauthorized("invalid_credential"))
                };
                waiting.set(wait);
                let result = revoked
                    .or(expired)
                    .or(disconnected)
                    .or(async { Ok(call.await) })
                    .await;
                waiting.set(false);
                result?
            } else {
                call.await
            };
            match reply {
                Ok(value) => tool_result(name, value),
                Err(message) => json!({"isError":true,"content":[{"type":"text","text":message}]}),
            }
        }
        _ => return failure(id, -32601, "Unknown method"),
    };
    data("200 OK", json!({"jsonrpc":"2.0","id":id,"result":result}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_io::{Async, block_on};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use futures_lite::future::poll_once;
    use globe_core::session::{Command, Event, Outcome};
    use globe_engine::{
        engine::{Engine, Space},
        history::Record,
    };
    use sha2::{Digest, Sha256};
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        time::Duration,
    };

    fn login(auth: &Store) -> String {
        let grants = &auth.outside;
        let resource = "http://127.0.0.1:9880/mcp";
        let callback = "http://127.0.0.1:9881/callback";
        let verifier = "a".repeat(43);
        let client = grants
            .register(json!({"redirect_uris":[callback]}))
            .expect("register");
        let mut form = Form::from([
            (
                "client_id".into(),
                client["client_id"].as_str().expect("client id").into(),
            ),
            ("redirect_uri".into(), callback.into()),
            ("resource".into(), resource.into()),
            ("state".into(), "test".into()),
            ("response_type".into(), "code".into()),
            ("code_challenge_method".into(), "S256".into()),
            (
                "code_challenge".into(),
                URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier)),
            ),
        ]);
        let invitation = grants
            .invite(crate::outside::Offer::Read)
            .expect("invitation");
        let review = grants.begin(resource, &form).expect("review");
        let redirect = grants
            .finish(&review.id, Some(&invitation), Consent::Read)
            .expect("approve");
        form.extend(redirect.query_pairs().into_owned());
        form.insert("grant_type".into(), "authorization_code".into());
        form.insert("code_verifier".into(), verifier);
        grants.token(resource, &form).expect("exchange")["access_token"]
            .as_str()
            .expect("bearer")
            .into()
    }

    #[test]
    fn wait_returns_full_width_output_in_both_mcp_representations() {
        let output = "界".repeat(199_998);
        let value = json!({"status":"completed","runId":"r","threadId":"t","output":output});
        let result = tool_result("t3_thread_wait", value.clone());
        assert_eq!(
            result["structuredContent"]["output"].as_str().map(str::len),
            Some(output.len())
        );
        let from_text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(from_text == value);
        assert!(data("200 OK", json!({"jsonrpc":"2.0","id":1,"result":result})).is_ok());
    }

    #[test]
    fn authenticated_wait_pins_the_run_and_releases_on_disconnect_or_revocation() {
        let space = Space {
            root: "/workspace/project".into(),
            name: "Project".into(),
            model: Default::default(),
            symbol: String::new(),
            colors: (0, 0),
            instructions: None,
        };
        let engine = Engine::new(None);
        engine.set_spaces(vec![space.clone()]);
        let mut record = Record::new(space.root.clone());
        record
            .session
            .apply(Event::Sent(Command::Prompt("First".into())));
        let handle = engine.adopt(record, space.model.clone());
        let shared = Shared::new(engine.clone(), space.id(), Access::default(), 9880);
        let auth = Store::new([1; 32], Access::default());
        let token = login(&auth);
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"t3_thread_wait","arguments":{"threadId":handle.id(),"timeoutMs":45000}
        }})
        .to_string();
        let phase = Cell::new("before connection");
        let scenario = async {
            for action in ["disconnect", "finish", "revoke"] {
                phase.set(action);
                let (server, mut client) = UnixStream::pair().expect("socket pair");
                write!(
                    client,
                    "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:9880\r\nAuthorization: Bearer {token}\r\n\
                     Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ).expect("request");
                let socket: Stream = Box::new(Async::new(server).expect("async stream"));
                let waiting = Cell::new(false);
                let mut serving =
                    std::pin::pin!(super::super::start(&shared, &auth, socket, &waiting));
                assert!(poll_once(&mut serving).await.is_none());
                assert!(waiting.get());
                if action == "disconnect" {
                    drop(client);
                    serving.await;
                    continue;
                }
                if action == "revoke" {
                    auth.outside.revoke_all().expect("revoke");
                } else {
                    handle.desk_with(|thread| {
                        let session = &mut thread.record_mut().session;
                        session.apply(Event::TurnFinished {
                            outcome: Outcome::Completed,
                        });
                    });
                    // Start another turn before the HTTP waiter gets to read the completion.
                    handle.desk_with(|thread| {
                        thread
                            .record_mut()
                            .session
                            .apply(Event::Sent(Command::Prompt("Second".into())));
                    });
                }
                serving.await;
                let mut response = String::new();
                client.read_to_string(&mut response).expect("response");
                if action == "revoke" {
                    assert!(response.starts_with("HTTP/1.1 401 "));
                    assert!(!response.contains(handle.id()));
                } else {
                    let (_, data) = response.split_once("\r\n\r\n").expect("body");
                    let reply: Value = serde_json::from_str(data).expect("json");
                    assert_eq!(
                        reply["result"]["structuredContent"],
                        json!({
                            "threadId":handle.id(),"runId":crate::ids::run(handle.id(),0),
                            "status":"completed","timedOut":false
                        })
                    );
                }
            }
        };
        block_on(scenario.or(async {
            Timer::after(Duration::from_secs(3)).await;
            panic!(
                "a pending wait failed to release its HTTP connection on {}",
                phase.get()
            );
        }));
        engine.shutdown();
    }
}
