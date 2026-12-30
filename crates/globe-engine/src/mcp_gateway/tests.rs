use super::*;
use globe_core::runtime::servers::{Config, Server, Transport};

use serde_json::json;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};

mod handoff;

fn http(url: &str) -> Server {
    Server {
        enabled: true,
        transport: Transport::Http {
            url: url.into(),
            headers: BTreeMap::new(),
        },
    }
}

impl Grant {
    fn fixture(url: &str, secret: &str) -> Self {
        Self {
            resource: url.into(),
            issuer: "https://example.org".into(),
            token_endpoint: "https://example.org/token".into(),
            client_id: "globe".into(),
            client_secret: String::new(),
            basic_auth: false,
            access_token: secret.into(),
            refresh_token: String::new(),
            expires_at: None,
        }
    }
}

#[test]
fn mcp_servers_save_respects_another_writer_and_rejects_a_stale_review() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let before = Config::default();
    let mut proposed = before.clone();
    proposed.put(None, "docs".into(), http("https://example.test/mcp"));
    let other = std::fs::File::open(root).unwrap();
    other.try_lock().unwrap();
    assert!(save(root, &before, &proposed).is_err());
    assert!(Config::read(root).unwrap() == before);
    drop(other);
    save(root, &before, &proposed).unwrap();
    assert!(save(root, &before, &before).is_err());
    assert!(Config::read(root).unwrap() == proposed);
}

#[test]
fn credentials_are_separate_from_the_profile_and_revoked_on_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let endpoint = "https://example.org/mcp";
    let mut config = Config::default();
    config.put(None, "board".into(), http(endpoint));
    config.write(root).unwrap();
    let target = Target::select(root, "mine", "board").unwrap();
    let credential = Grant::fixture(endpoint, "private-token");
    target.install(&credential, || true).unwrap();
    let current = Config::read(root).unwrap();
    assert!(matches!(
        current.effective(Some("mine")).servers["board"].transport,
        Transport::OAuth { .. }
    ));
    assert!(matches!(
        current.effective(Some("other")).servers["board"].transport,
        Transport::Http { .. }
    ));
    let file = std::fs::read_to_string(root.join("tools.json")).unwrap();
    assert!(!file.contains("private-token"));
    assert_eq!(target.access(false).unwrap().access_token, "private-token");
    assert!(target.access(true).is_err(), "ACP needs a separate opt-in");
    let mut other = target.clone();
    other.project = "other".into();
    assert!(other.access(false).is_err());
    let mut replacement = current.clone();
    replacement.remove(Some("mine"), "board");
    save(root, &current, &replacement).unwrap();
    assert!(target.access(false).is_err());
    current.write(root).unwrap();
    assert!(
        target.access(false).is_err(),
        "an older profile must not restore a revoked key"
    );
}

pub(crate) fn signed_peer(root: &Path, project: &str, name: &str, origin: &str) {
    signed_target(root, project, name, origin);
}

fn signed_target(root: &Path, project: &str, name: &str, origin: &str) -> Target {
    let url = format!("{origin}/mcp");
    let mut config = Config::read(root).unwrap();
    config.put(Some(project), name.into(), http(&url));
    config.write(root).unwrap();
    let target = Target::select(root, project, name).unwrap();
    let mut grant = Grant::fixture(&url, "private-test-bearer");
    grant.issuer = origin.into();
    grant.token_endpoint = format!("{origin}/oauth/mcp/token");
    grant.expires_at = Some(jiff::Timestamp::now().as_second() + 3600);
    target.install(&grant, || true).unwrap();
    target
}

pub(crate) fn mock(
    count: usize,
    respond: impl Fn(&str, &str, &str, &str) -> (u16, String, String) + Send + 'static,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let base = origin.clone();
    let child = thread::spawn(move || {
        for _ in 0..count {
            let mut stream = wire::incoming(&listener, Duration::from_secs(8))
                .unwrap()
                .expect("loopback request");
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut start = String::new();
            reader.read_line(&mut start).unwrap();
            let path = start.split_whitespace().nth(1).unwrap();
            let mut headers = String::new();
            let mut len = 0;
            for _ in 0..64 {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("content-length")
                {
                    len = value.trim().parse().unwrap();
                }
                headers.push_str(&line);
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let (status, extra, value) =
                respond(&base, path, &headers, std::str::from_utf8(&body).unwrap());
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{value}",
                value.len()
            ).unwrap();
        }
    });
    (origin, child)
}

#[test]
fn only_thread_wait_requests_can_outlast_the_normal_gateway_deadline() {
    let client = wire::client("http://127.0.0.1/mcp").unwrap();
    assert_eq!(
        client.config().timeouts().global,
        Some(Duration::from_secs(20))
    );
    let mut call = json!({"jsonrpc":"2.0","id":"wait","method":"tools/call","params":{
        "name":"t3_thread_wait","arguments":{"threadId":"thread"}
    }});
    assert_eq!(wire::wait_timeout(&call), Some(Duration::from_secs(40)));
    call["params"]["arguments"]["timeoutMs"] = json!(45_000);
    assert_eq!(wire::wait_timeout(&call), Some(Duration::from_secs(55)));
    for timeout in [json!(0), json!(45_001), json!(u64::MAX), json!("45000")] {
        call["params"]["arguments"]["timeoutMs"] = timeout;
        assert_eq!(wire::wait_timeout(&call), None);
    }
    call["params"]["arguments"]["timeoutMs"] = json!(45_000);
    call["params"]["name"] = json!("t3_thread_read");
    assert_eq!(wire::wait_timeout(&call), None);
    call["params"]["name"] = json!("t3_thread_wait");
    call["method"] = json!("tools/list");
    assert_eq!(wire::wait_timeout(&call), None);
    call["method"] = json!("tools/call");
    call.as_object_mut().unwrap().remove("id");
    assert_eq!(wire::wait_timeout(&call), None);
}

pub(super) fn wait_gateway(root: &Path) -> (Gateway, String, thread::JoinHandle<()>) {
    let (origin, worker) = mock(2, |_, path, _, body| {
        assert_eq!(path, "/mcp");
        let request: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(request["params"]["name"], "t3_thread_wait");
        let args = &request["params"]["arguments"];
        assert_eq!(args["threadId"], "thread");
        if request["id"] == 1 {
            assert!(args.get("timeoutMs").is_none());
        } else {
            assert_eq!(args["timeoutMs"], 45_000);
        }
        let reply = json!({"jsonrpc":"2.0","id":request["id"],"result":{
            "content":[],"structuredContent":{"threadId":"thread","timedOut":true}
        }});
        (200, String::new(), reply.to_string())
    });
    let endpoint = format!("{origin}/mcp");
    let mut config = Config::default();
    config.allow_acp("mine", true);
    config.put(None, "board".into(), http(&endpoint));
    config.write(root).unwrap();
    Target::select(root, "mine", "board")
        .unwrap()
        .install(&Grant::fixture(&endpoint, "test-token"), || true)
        .unwrap();
    let table = Config::read(root).unwrap().effective(Some("mine"));
    let (gateway, mut keys) = relay::open(root, "mine", true, &table).unwrap();
    (gateway, keys.remove("board").unwrap(), worker)
}

#[test]
fn sign_in_binds_the_approved_origin_resource_and_pkce_then_rejects_unrelated_callbacks() {
    let (origin, requests) = mock(5, |base, path, headers, body| {
        assert!(!headers.to_ascii_lowercase().contains("authorization:"));
        let response = match path {
            "/mcp" => {
                return (
                    401,
                    format!(
                        "WWW-Authenticate: Bearer resource_metadata=\"{base}/details\", scope=\"board.read\"\r\n"
                    ),
                    String::new(),
                );
            }
            "/details" => {
                json!({"resource":format!("{base}/mcp"),"authorization_servers":[base],"scopes_supported":["admin"]})
            }
            "/.well-known/oauth-authorization-server" => json!({
                "issuer":base,"authorization_endpoint":format!("{base}/authorize"),
                "token_endpoint":format!("{base}/token"),"registration_endpoint":format!("{base}/register"),
                "code_challenge_methods_supported":["S256"]
            }),
            "/register" => {
                let spec: serde_json::Value = serde_json::from_str(body).unwrap();
                assert_eq!(spec["token_endpoint_auth_method"], "none");
                assert!(
                    spec["redirect_uris"][0]
                        .as_str()
                        .unwrap()
                        .starts_with("http://127.0.0.1:")
                );
                json!({"client_id":"registered-client"})
            }
            "/token" => {
                let form = url::form_urlencoded::parse(body.as_bytes()).collect::<BTreeMap<_, _>>();
                assert_eq!(form["code"], "authorized-code");
                assert_eq!(form["resource"], format!("{base}/mcp"));
                assert_eq!(form["client_id"], "registered-client");
                assert!(form["code_verifier"].len() >= 43);
                json!({"access_token":"access-private","refresh_token":"refresh-private","token_type":"Bearer","expires_in":900})
            }
            _ => panic!("unexpected path {path}"),
        };
        (200, String::new(), response.to_string())
    });
    let temp = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.put(None, "board".into(), http(&format!("{origin}/mcp")));
    config.write(temp.path()).unwrap();
    let approval = discover(temp.path(), "mine", "board").unwrap();
    assert_eq!(approval.scopes(), "board.read");
    let pending = approval.authorize(String::new(), String::new()).unwrap();
    let target = pending.target.clone();
    let auth = url::Url::parse(pending.url()).unwrap();
    let args = auth.query_pairs().collect::<BTreeMap<_, _>>();
    assert_eq!(auth.path(), "/authorize");
    assert_eq!(args["code_challenge_method"], "S256");
    assert_eq!(args["resource"], format!("{origin}/mcp"));
    assert_eq!(args["scope"], "board.read");
    assert_eq!(args["code_challenge"].len(), 43);
    assert!(!auth.as_str().contains("code_verifier"));
    let redirect = args["redirect_uri"].to_string();
    let state = args["state"].to_string();
    let browser = thread::spawn(move || {
        let local = ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(6)))
            .build();
        let agent: ureq::Agent = local.into();
        for (key, status) in [("wrong", 400), (state.as_str(), 200)] {
            let result = agent
                .get(format!("{redirect}?code=authorized-code&state={key}"))
                .call()
                .unwrap();
            assert_eq!(result.status().as_u16(), status);
        }
    });
    pending.finish(&AtomicBool::new(false)).unwrap();
    browser.join().unwrap();
    requests.join().unwrap();
    assert_eq!(target.access(false).unwrap().access_token, "access-private");
    let profile = std::fs::read_to_string(temp.path().join("tools.json")).unwrap();
    assert!(!profile.contains("private"));
    assert!(!profile.contains("registered-client"));
}

#[test]
fn relay_refreshes_privately_binds_valid_sessions_and_stops_after_sign_out() {
    let (origin, requests) = mock(5, |base, path, headers, body| {
        let lower = headers.to_ascii_lowercase();
        assert!(!lower.contains("x-orbit-session"));
        if path == "/token" {
            assert!(body.contains("grant_type=refresh_token"));
            assert!(body.contains("refresh_token=refresh-secret"));
            return (
                200,
                String::new(),
                json!({"access_token":"upstream-secret","token_type":"bearer","expires_in":600})
                    .to_string(),
            );
        }
        assert_eq!(path, "/mcp");
        assert!(lower.contains("authorization: bearer upstream-secret"));
        if body.contains("address") {
            return (
                200,
                String::new(),
                json!({"jsonrpc":"2.0","result":format!("{base}/mcp"),"id":0}).to_string(),
            );
        }
        if body.contains("probe") {
            return (
                200,
                "Mcp-Session-Id: rejected-session\r\n".into(),
                json!({"jsonrpc":"2.0","result":"rejected-session","id":0}).to_string(),
            );
        }
        if body.contains("initialize") {
            assert!(!lower.contains("mcp-session-id"));
            return (
                200,
                "Mcp-Session-Id: private-id\r\n".into(),
                json!({"jsonrpc":"2.0","result":{},"id":1}).to_string(),
            );
        }
        assert!(lower.contains("mcp-session-id: private-id"));
        (
            200,
            String::new(),
            r#"{"result":"upstream\u002dsecret"}"#.to_string(),
        )
    });
    let temp = tempfile::tempdir().unwrap();
    let endpoint = format!("{origin}/mcp");
    let root = temp.path();
    let mut config = Config::default();
    config.put(None, "board".into(), http(&endpoint));
    config.write(root).unwrap();
    let target = Target::select(root, "mine", "board").unwrap();
    let mut grant = Grant::fixture(&endpoint, "expired");
    grant.expires_at = Some(1);
    grant.issuer = origin.clone();
    grant.token_endpoint = format!("{origin}/token");
    grant.refresh_token = "refresh-secret".into();
    target.install(&grant, || true).unwrap();
    let state = Config::read(root).unwrap();
    let table = state.effective(Some("mine"));
    let (gateway, mut keys) = relay::open(root, "mine", false, &table).unwrap();
    let key = keys.remove("board").unwrap();
    let url = format!("http://127.0.0.1:{}/mcp/board", gateway.port);
    let client = wire::client(&url).unwrap();
    let send = |key: &str, session: Option<&str>| {
        let mut post = client.post(&url).header("X-Orbit-Session", key);
        if let Some(id) = session {
            post = post.header("Mcp-Session-Id", id);
        }
        let method = if session.is_some() {
            "tools/list"
        } else {
            "initialize"
        };
        post.send_json(json!({"jsonrpc": "2.0", "method": method, "id": 1}))
            .unwrap()
    };
    assert_eq!(send("wrong", None).status().as_u16(), 403);
    for method in ["probe", "address"] {
        let mut unsafe_response = client
            .post(&url)
            .header("X-Orbit-Session", &key)
            .send_json(json!({"jsonrpc":"2.0","method":method,"id":0}))
            .unwrap();
        assert_eq!(unsafe_response.status().as_u16(), 502);
        assert!(
            !unsafe_response
                .body_mut()
                .read_to_string()
                .unwrap()
                .contains(&origin)
        );
    }
    let mut hello = send(&key, None);
    assert_eq!(hello.status().as_u16(), 200);
    let local = hello.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_string();
    assert_ne!(local, "private-id");
    assert!(
        !hello
            .body_mut()
            .read_to_string()
            .unwrap()
            .contains("secret")
    );
    assert_eq!(send(&key, Some("foreign")).status().as_u16(), 403);
    let mut rejected = send(&key, Some(&local));
    assert_eq!(rejected.status().as_u16(), 502);
    assert!(
        !rejected
            .body_mut()
            .read_to_string()
            .unwrap()
            .contains("upstream-secret")
    );
    requests.join().unwrap();
    save(root, &state, &config).unwrap();
    assert_eq!(send(&key, Some(&local)).status().as_u16(), 403);
    drop(gateway);
}

#[test]
fn signed_relays_reserve_thread_import_even_before_listing_tools() {
    let (origin, worker) = mock(2, |_, path, _, body| {
        assert_eq!(path, "/mcp");
        let frame: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(frame["method"], "tools/list");
        let reply = json!({"jsonrpc":"2.0","id":frame["id"],"result":{"tools":[
            {"name":"t3_thread_import","inputSchema":{"type":"object"}},
            {"name":"t3_thread_read","inputSchema":{"type":"object"}}
        ]}});
        (200, String::new(), reply.to_string())
    });
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = Config::default();
    config.allow_acp("mine", true);
    config.write(root).unwrap();
    signed_peer(root, "mine", "office", &origin);
    let table = Config::read(root).unwrap().effective(Some("mine"));
    for (acp, path) in [(false, "/mcp/office"), (true, "/mcp-stdio")] {
        let (gateway, keys) = relay::open(root, "mine", acp, &table).unwrap();
        let url = format!("http://127.0.0.1:{}{path}", gateway.port);
        let client = wire::client(&url).unwrap();
        let send = |frame| {
            client
                .post(&url)
                .header("X-Orbit-Session", &keys["office"])
                .send_json(frame)
                .unwrap()
        };
        let call = json!({"jsonrpc":"2.0","method":"tools/call","id":1,
            "params":{"name":"t3_thread_import","arguments":{}}});
        assert_eq!(send(call).status().as_u16(), 403);
        let direct = json!({"jsonrpc":"2.0","method":"t3_thread_import","id":2});
        assert_eq!(send(direct).status().as_u16(), 403);
        let mut response = send(json!({"jsonrpc":"2.0","method":"tools/list","id":3}));
        let reply: serde_json::Value = response.body_mut().read_json().unwrap();
        assert_eq!(
            reply["result"]["tools"],
            json!([
                {"name":"t3_thread_read","inputSchema":{"type":"object"}}
            ])
        );
    }
    worker.join().unwrap();
}

#[test]
fn signing_in_to_an_import_does_not_enable_it_or_rewrite_a_changed_server() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let endpoint = "https://example.org/mcp";
    let mut config = Config::default();
    let mut disabled = http(endpoint);
    disabled.enabled = false;
    config.put(Some("mine"), "board".into(), disabled);
    config.write(root).unwrap();
    let original = Target::select(root, "mine", "board").unwrap();
    let grant = Grant::fixture(endpoint, "test-secret");
    let mut replacement = config.clone();
    replacement.put(
        Some("mine"),
        "board".into(),
        http("https://other.example/mcp"),
    );
    replacement.write(root).unwrap();
    assert!(original.install(&grant, || true).is_err());
    assert!(Config::read(root).unwrap() == replacement);
    config.write(root).unwrap();
    original.install(&grant, || true).unwrap();
    let saved = Config::read(root).unwrap();
    assert!(!saved.effective(Some("mine")).servers["board"].enabled);
    assert!(original.access(false).is_err());
}

#[test]
fn untrusted_metadata_cannot_redirect_protected_requests_or_publish_an_unapproved_client() {
    let (origin, requests) = mock(3, |base, path, _, _| {
        let response = match path {
            "/mcp" => return (401, String::new(), String::new()),
            "/.well-known/oauth-protected-resource/mcp" => json!({
                "resource": format!("{base}/mcp"),
                "authorization_servers": [base]
            }),
            "/.well-known/oauth-authorization-server" => json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": "https://different.invalid/token",
                "code_challenge_methods_supported": ["S256"]
            }),
            _ => panic!("unexpected path {path}"),
        };
        (200, String::new(), response.to_string())
    });
    let temp = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.put(None, "board".into(), http(&format!("{origin}/mcp")));
    config.write(temp.path()).unwrap();
    let approval = discover(temp.path(), "mine", "board").unwrap();
    assert!(
        approval
            .authorize("registered".into(), "private-secret".into())
            .is_err()
    );
    requests.join().unwrap();
    assert!(Config::read(temp.path()).unwrap() == config);
}

#[test]
fn event_streams_end_at_the_matching_reply_and_omit_remote_ids_and_escaped_secrets() {
    let examples = [
        "\u{feff}: ping\nid: upstream-identifier\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"progress\"}\n\ndata: {\"id\":2,\"result\":\ndata: false}\n\n".to_owned(),
        "data: {\"id\":3,\"result\":{\"tools\":[{\"name\":\"t3_thread_import\"},{\"name\":\"t3_thread_read\"}]}}\n\ndata: invalid\n\n".to_owned()
    ].join("");
    let mut data = ureq::Body::builder().data(examples);
    let reply = messages::body(&mut data, true, Some(&json!(3)), &["sensitive"]).unwrap();
    let text = std::str::from_utf8(&reply).unwrap();
    assert!(text.contains("\"id\":3"));
    assert!(text.contains("t3_thread_read"));
    assert!(!text.contains("t3_thread_import"));
    assert!(!text.contains("upstream-identifier"));
    let mut unsafe_data =
        ureq::Body::builder().data("data: {\"id\":3,\"result\":\"sen\\u0073itive\"}\r\n\r\n");
    assert!(messages::body(&mut unsafe_data, true, Some(&json!(3)), &["sensitive"]).is_err());
}

#[test]
fn cancellation_while_the_store_is_prompting_leaves_no_new_grant() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let url = "https://example.org/mcp";
    let mut config = Config::default();
    config.put(None, "board".into(), http(url));
    config.write(root).unwrap();
    let target = Target::select(root, "mine", "board").unwrap();
    let checks = std::cell::Cell::new(0);
    let active = || {
        checks.set(checks.get() + 1);
        checks.get() == 1
    };
    assert!(
        target
            .install(&Grant::fixture(url, "test-secret"), active)
            .is_err()
    );
    assert!(target.load().is_err());
    assert!(Config::read(root).unwrap() == config);
}

#[test]
fn unauthorized_calls_are_not_replayed_and_only_the_next_request_uses_a_fresh_token() {
    let (origin, worker) = mock(3, |_, path, headers, body| {
        let headers = headers.to_ascii_lowercase();
        match path {
            "/token" => {
                assert!(body.contains("refresh_token=renewal"));
                let response = json!({
                    "token_type": "Bearer",
                    "access_token": "fresh-token",
                    "refresh_token": "next-renewal"
                });
                (200, String::new(), response.to_string())
            }
            "/mcp" if headers.contains("authorization: bearer old-token") => {
                (401, String::new(), String::new())
            }
            "/mcp" => {
                assert!(headers.contains("authorization: bearer fresh-token"));
                assert!(body.contains("tools/list"));
                (
                    200,
                    String::new(),
                    json!({"jsonrpc":"2.0","id":2,"result":{"tools":[]}}).to_string(),
                )
            }
            _ => panic!("unexpected upstream"),
        }
    });
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let endpoint = format!("{origin}/mcp");
    let mut config = Config::default();
    config.put(None, "board".into(), http(&endpoint));
    config.write(root).unwrap();
    let target = Target::select(root, "mine", "board").unwrap();
    let mut grant = Grant::fixture(&endpoint, "old-token");
    grant.issuer = origin.clone();
    grant.token_endpoint = format!("{origin}/token");
    grant.refresh_token = "renewal".into();
    target.install(&grant, || true).unwrap();
    let table = Config::read(root).unwrap().effective(Some("mine"));
    let (gateway, mut keys) = relay::open(root, "mine", false, &table).unwrap();
    let key = keys.remove("board").unwrap();
    let url = format!("http://127.0.0.1:{}/mcp/board", gateway.port);
    let client = wire::client(&url).unwrap();
    for (id, method, status) in [(1, "tools/call", 403), (2, "tools/list", 200)] {
        let response = client
            .post(&url)
            .header("X-Orbit-Session", &key)
            .send_json(json!({"id":id,"jsonrpc":"2.0","method":method}))
            .unwrap();
        assert_eq!(response.status().as_u16(), status);
    }
    worker.join().unwrap();
    assert_eq!(target.load().unwrap().refresh_token, "next-renewal");
}

#[test]
fn issuer_path_never_changes_the_origin_of_metadata_fallbacks() {
    let issuer = url::Url::parse("https://login.example.org//tenant.local/workspace/").unwrap();
    let candidates = discovery::issuer_metadata(&issuer);
    assert_eq!(candidates.len(), 3);
    for url in candidates {
        assert_eq!(url.origin(), issuer.origin());
        assert!(url.path().contains("//tenant.local/workspace"));
    }
}
