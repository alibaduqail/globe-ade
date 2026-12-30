use super::{
    Target,
    messages::{self, LIMIT},
    wire::{self, Request, client, reply},
};
use globe_core::{
    policy::{self, Capability},
    runtime::{
        InteractionMode, Permissions, Settings,
        servers::{Effective, Transport},
    },
};
use rustix::event::{PollFd, PollFlags, poll};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Write,
    net::{TcpListener, TcpStream},
    os::unix::net::UnixStream,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use subtle::ConstantTimeEq;
use ureq::http::HeaderValue;
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) struct Gateway {
    pub(super) port: u16,
    pub(crate) peers: Option<super::Peers>,
    active: Arc<AtomicBool>,
    _shutdown: UnixStream,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

struct Route {
    target: Target,
    key: Zeroizing<String>,
    session: Option<(String, String)>,
}

pub(crate) fn bind(
    root: &Path,
    project: &str,
    acp: bool,
    settings: &mut Settings,
) -> Option<Gateway> {
    let tools = settings.tools.as_mut()?;
    if settings.interaction == InteractionMode::Plan
        || acp && !tools.allow_acp_servers
        || !acp
            && matches!(
                settings.permissions,
                Permissions::Plan | Permissions::Manual
            )
    {
        return None;
    }
    let (gateway, keys) = open(root, project, acp, tools)?;
    Arc::make_mut(tools).bind_gateway(gateway.port, keys);
    Some(gateway)
}

pub(super) fn open(
    root: &Path,
    project: &str,
    acp: bool,
    tools: &Effective,
) -> Option<(Gateway, BTreeMap<String, String>)> {
    if !cfg!(any(target_os = "macos", test, feature = "test-support"))
        || !policy::current().allows(Capability::McpGateway)
    {
        return None;
    }
    let mut routes = BTreeMap::new();
    let mut keys = BTreeMap::new();
    for (name, server) in &tools.servers {
        if server.enabled
            && let Transport::OAuth { url, grant } = &server.transport
        {
            let target = Target {
                root: root.to_owned(),
                project: project.into(),
                name: name.clone(),
                url: url.clone(),
                reference: grant.clone(),
                enabled: true,
            };
            let key = Uuid::new_v4().simple().to_string();
            keys.insert(name.clone(), key.clone());
            routes.insert(
                format!("/mcp/{name}"),
                Route {
                    target,
                    key: Zeroizing::new(key),
                    session: None,
                },
            );
        }
    }
    if routes.is_empty() {
        return None;
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let (shutdown, closed) = UnixStream::pair().ok()?;
    let active = Arc::new(AtomicBool::new(true));
    let live = active.clone();
    let peers = Some(super::Peers::new(
        routes.values().map(|r| r.target.clone()),
        acp,
    ));
    thread::Builder::new()
        .name("MCP relay".into())
        .spawn(move || {
            let mut fds = [
                PollFd::new(&listener, PollFlags::IN),
                PollFd::new(&closed, PollFlags::IN),
            ];
            while live.load(Ordering::Acquire) {
                match poll(&mut fds, None) {
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(_) => break,
                    Ok(_) if !fds[1].revents().is_empty() => break,
                    Ok(_) => {}
                }
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let response = serve(&mut stream, &mut routes, acp, &live);
                if let Err(status) = response {
                    reply(
                        &mut stream,
                        status,
                        "This MCP route is unavailable. Check Settings → Tools and skills.",
                    );
                }
            }
        })
        .ok()?;
    Some((
        Gateway {
            port,
            peers,
            active,
            _shutdown: shutdown,
        },
        keys,
    ))
}

fn serve(
    stream: &mut TcpStream,
    routes: &mut BTreeMap<String, Route>,
    acp: bool,
    active: &AtomicBool,
) -> Result<(), u16> {
    let mut request = Request::read(stream, LIMIT).map_err(|_| 400u16)?;
    let session = request.headers.get("x-orbit-session").ok_or(403u16)?;
    if request.headers.contains_key("origin")
        || request.headers.contains_key("authorization")
        || !active.load(Ordering::Acquire)
    {
        return Err(403);
    }
    let valid = |r: &Route| bool::from(session.as_bytes().ct_eq(r.key.as_bytes()));
    let stdio = acp && request.path == "/mcp-stdio";
    let route = if stdio {
        routes.values_mut().find(|r| valid(r))
    } else {
        routes.get_mut(&request.path).filter(|r| valid(r))
    }
    .ok_or(403u16)?;
    let supplied = request.headers.get("mcp-session-id");
    if route.session.as_ref().map(|(local, _)| local) != supplied {
        return Err(403);
    }
    let (delete, id, timeout) = match request.method.as_str() {
        "DELETE" if request.body.is_empty() && supplied.is_some() => (true, None, None),
        "POST"
            if request
                .headers
                .get("content-type")
                .is_some_and(|value| value.split(';').next() == Some("application/json")) =>
        {
            let data: Value = serde_json::from_slice(&request.body).map_err(|_| 400u16)?;
            if data["jsonrpc"] != "2.0" || !data.is_object() {
                return Err(400);
            }
            if data["params"]["name"] == super::peers::IMPORT
                || data["method"] == super::peers::IMPORT
            {
                return Err(403);
            }
            // Forward the object we checked. Duplicate keys can otherwise select
            // a different operation on servers with a different JSON parser.
            request.body.clear();
            serde_json::to_writer(&mut request.body, &data).map_err(|_| 400u16)?;
            if request.body.len() > LIMIT {
                return Err(400);
            }
            (false, data.get("id").cloned(), wire::wait_timeout(&data))
        }
        _ => return Err(405),
    };
    // The exiting helper is the only holder of this local ID. Even a failed
    // upstream DELETE must leave the next helper able to initialize.
    let closing = if stdio && delete {
        route.session.take()
    } else {
        None
    };
    let bound = closing.as_ref().or(route.session.as_ref());
    let grant = route.target.access(acp).map_err(|_| 403u16)?;
    let agent = client(&grant.resource).map_err(|_| 502u16)?;
    let mut auth = HeaderValue::from_str(&Zeroizing::new(format!("Bearer {}", grant.access_token)))
        .map_err(|_| 502u16)?;
    auth.set_sensitive(true);
    let mut headers = vec![("authorization", auth)];
    if let Some((_, id)) = bound {
        let mut value = HeaderValue::from_str(id).map_err(|_| 502u16)?;
        value.set_sensitive(true);
        headers.push(("mcp-session-id", value));
    }
    if let Some(version) = request.headers.get("mcp-protocol-version") {
        headers.push((
            "mcp-protocol-version",
            super::wire::version(version).ok_or(400u16)?,
        ));
    }
    if !active.load(Ordering::Acquire) || route.target.authorized(acp).is_err() {
        return Err(403);
    }
    let mut upstream = if delete {
        let mut req = agent.delete(&grant.resource);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        req.call()
    } else {
        let mut req = wire::post(&agent, &grant.resource, timeout)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        for (name, value) in headers {
            req = req.header(name, value);
        }
        req.send(request.body.as_slice())
    }
    .map_err(|_| 502u16)?;
    let status = upstream.status().as_u16();
    if status == 401 {
        let _ = route.target.rejected(acp, &grant.access_token);
        return Err(403);
    }
    if !matches!(status, 200 | 202 | 204) {
        return Err(if status == 403 { 403 } else { 502 });
    }
    let kind = match upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
    {
        Some("text/event-stream") => "text/event-stream",
        Some("application/json") => "application/json",
        _ if status != 200 || delete => "application/json",
        _ => return Err(502),
    };
    let mut extra = String::new();
    let mut pending_session = None;
    if let Some(value) = upstream.headers().get("mcp-session-id") {
        let id = value.to_str().map_err(|_| 502u16)?;
        if id.is_empty() || id.len() > 1024 || !id.bytes().all(|c| c.is_ascii_graphic()) {
            return Err(502);
        }
        let local = match bound {
            Some((local, remote)) if remote == id => local,
            Some(_) => return Err(502),
            None => {
                &pending_session
                    .insert((Uuid::new_v4().to_string(), id.to_owned()))
                    .0
            }
        };
        if !delete {
            extra = format!("Mcp-Session-Id: {local}\r\n");
        }
    }
    let session = bound.or(pending_session.as_ref());
    let body = messages::body(
        upstream.body_mut(),
        kind == "text/event-stream",
        id.as_ref(),
        &[
            &grant.access_token,
            &grant.refresh_token,
            &grant.client_secret,
            &grant.resource,
            &grant.issuer,
            &grant.token_endpoint,
            &route.target.reference,
            session.map_or("", |(_, id)| id.as_str()),
            &route.key,
        ],
    )?;
    if !active.load(Ordering::Acquire) || route.target.authorized(acp).is_err() {
        return Err(403);
    }
    if delete {
        route.session = None;
    } else if pending_session.is_some() {
        route.session = pending_session;
    }
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Globe\r\nContent-Type: {kind}\r\n{extra}Cache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
    Ok(())
}
