//! Drive the projected ACP command past OAuth and the real host relay.
#![allow(clippy::unwrap_used)]

use globe_core::{
    process::{Leftovers, Limit, capture},
    runtime::{Update, servers::Config},
    session::Event,
};
use globe_engine::{
    accounts::Provider,
    archive::Worker,
    engine::space_id,
    history::Record,
    mcp_gateway::{
        self,
        testing::{Request, client, incoming},
    },
    models::{Catalog, LocalAgent, Model},
    thread::{Effect, Thread},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::{Shutdown, TcpListener},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Command, Output, Stdio},
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};

const VERSION: &str = "2025-06-18";

#[test]
fn gateway_stdio_rejects_incomplete_or_malformed_launches_without_printing_help() {
    let home = tempfile::tempdir().unwrap();
    let args = ["mcp", "--gateway-stdio"];
    let missing = super::invoke(home.path(), &args);
    assert!(!missing.status.success() && missing.stdout.is_empty());
    let key = uuid::Uuid::new_v4().simple().to_string();
    for (port, route) in [
        ("0", key.as_str()),
        ("1234/path", &key),
        ("1234", "invalid"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_globe"))
            .args(args)
            .env_clear()
            .env("HOME", home.path())
            .env("GLOBE_MCP_PORT", port)
            .env("GLOBE_MCP_ROUTE", route)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
}

fn upstream() -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let base = origin.clone();
    let worker = thread::spawn(move || {
        let mut expected = [
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call",
            "delete",
            "initialize",
        ]
        .into_iter();
        for _ in 0..11 {
            let mut stream = incoming(&listener, Duration::from_secs(15))
                .unwrap()
                .expect("MCP request");
            let request = Request::read(&mut stream, 16 << 10).unwrap();
            let mut status = 200;
            let mut extra = "";
            let mut kind = "application/json";
            let body = match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/inbox") => {
                    status = 401;
                    String::new()
                }
                ("GET", "/.well-known/oauth-protected-resource/inbox") => json!({
                    "resource":format!("{base}/inbox"),"authorization_servers":[base]
                }).to_string(),
                ("GET", "/.well-known/oauth-authorization-server") => json!({
                    "issuer":base,"authorization_endpoint":format!("{base}/authorize"),
                    "token_endpoint":format!("{base}/token"),"code_challenge_methods_supported":["S256"]
                }).to_string(),
                ("POST", "/token") => json!({
                    "access_token":"access-private","refresh_token":"refresh-private","token_type":"Bearer"
                }).to_string(),
                ("POST" | "DELETE", "/inbox") => {
                    assert_eq!(request.headers["authorization"], "Bearer access-private");
                    assert!(!request.headers.contains_key("x-orbit-session"));
                    let data: Value = if request.method == "DELETE" {
                        assert!(request.body.is_empty());
                        json!({"method":"delete"})
                    } else {
                        serde_json::from_slice(&request.body).unwrap()
                    };
                    let method = data["method"].as_str().unwrap();
                    assert_eq!(expected.next(), Some(method));
                    if method == "initialize" {
                        assert!(!request.headers.contains_key("mcp-session-id"));
                        extra = "Mcp-Session-Id: upstream-session\r\n";
                    } else {
                        assert_eq!(request.headers["mcp-session-id"], "upstream-session");
                        assert_eq!(request.headers["mcp-protocol-version"], VERSION);
                    }
                    let reply = |result: Value| {
                        json!({"jsonrpc":"2.0","id":data["id"],"result":result})
                    };
                    match method {
                        "initialize" => reply(json!({
                            "protocolVersion":VERSION,
                            "capabilities":{"tools":{}},
                            "serverInfo":{"name":"inbox","version":"1"}
                        })).to_string(),
                        "notifications/initialized" | "delete" => {
                            // A server may decline session termination. A new helper still starts fresh.
                            status = if method == "delete" { 405 } else { 202 };
                            String::new()
                        }
                        "tools/list" => reply(json!({
                            "tools":[{"name":"unread","inputSchema":{"type":"object"}}]
                        })).to_string(),
                        "tools/call" => {
                            assert_eq!(data["params"], json!({"name":"unread","arguments":{"limit":1}}));
                            kind = "text/event-stream";
                            let notice = json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"});
                            let result = reply(json!({"content":[{"type":"text","text":"one message"}]}));
                            format!("id: private-event\ndata: {notice}\n\ndata: {result}\n\n")
                        }
                        _ => panic!("unexpected call"),
                    }
                }
                ("GET", "/done") => {
                    assert!(expected.next().is_none());
                    write!(stream, "HTTP/1.1 204 Done\r\nConnection: close\r\n\r\n").unwrap();
                    return;
                }
                _ => panic!("unexpected path"),
            };
            write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: {kind}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
        panic!("unexpected extra request");
    });
    (origin, worker)
}

fn sign_in(root: &Path, project: &str, origin: &str) -> Config {
    let mut config: Config = serde_json::from_value(json!({"projectSettingsOverrides":{project:{
        "allowAcpServers":true,
        "mcpServers":{
            "archive":{"url":format!("{origin}/archive"), "oauthGrant":uuid::Uuid::new_v4().to_string()},
            "inbox":{"url":format!("{origin}/inbox")}
        }
    }}})).unwrap();
    config.write(root).unwrap();
    let pending = mcp_gateway::discover(root, project, "inbox")
        .unwrap()
        .authorize("scripted-client".into(), "client-private".into())
        .unwrap();
    let url = url::Url::parse(pending.url()).unwrap();
    let query = url.query_pairs().collect::<BTreeMap<_, _>>();
    let browser = client(&query["redirect_uri"]).unwrap();
    let callback = format!(
        "{}?code=approved&state={}",
        query["redirect_uri"], query["state"]
    );
    let browser = thread::spawn(move || {
        assert_eq!(browser.get(callback).call().unwrap().status(), 200);
    });
    pending.finish(&AtomicBool::new(false)).unwrap();
    browser.join().unwrap();
    config.enable(Some(project), "inbox", false);
    config
}

fn offered_servers(root: &Path, project: &Path, worker: &Worker) -> (Thread, Value) {
    let program = root.join("agent");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
IFS= read -r init
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
IFS= read -r new
printf '%s\n' "$new" > received
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}'
IFS= read -r prompt
IFS= read -r next
"#,
    );
    let agent = LocalAgent::new("Mail".into(), program, vec![], vec![]).unwrap();
    let model = Model {
        provider: Provider::Acp,
        backend: Some(agent.id()),
        id: None,
    };
    let mut catalog = Catalog::loading();
    catalog.set_local_agents(vec![agent]);
    let mut owner = Thread::new(
        Record::new(project.into()),
        Some(worker.archive.clone()),
        model,
    );
    owner.submit(&catalog, "Read my inbox").unwrap();
    let updates = owner
        .take_effects()
        .into_iter()
        .find_map(|e| match e {
            Effect::Agent(_, updates) => Some(updates),
            _ => None,
        })
        .expect("started ACP");
    loop {
        match updates.recv_blocking().unwrap() {
            Update::Event(Event::TurnStarted { .. }) => break,
            Update::Error(why) => panic!("{why}"),
            Update::Event(Event::ProcessExited { .. }) => panic!("ACP exited"),
            _ => {}
        }
    }
    let frame: Value =
        serde_json::from_slice(&fs::read(project.join("received")).unwrap()).unwrap();
    (owner, frame["params"]["mcpServers"].clone())
}

fn launch(root: &Path, server: &Value) -> (BufReader<UnixStream>, thread::JoinHandle<Output>) {
    let (us, child) = UnixStream::pair().unwrap();
    us.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    assert_eq!(server["command"], env!("CARGO_BIN_EXE_globe"));
    let mut command = Command::new(server["command"].as_str().unwrap());
    command
        .env_clear()
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join(".config"))
        .args(
            server["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap()),
        )
        .stdin(Stdio::from(OwnedFd::from(child.try_clone().unwrap())))
        .stdout(Stdio::from(OwnedFd::from(child)))
        .stderr(Stdio::piped());
    for pair in server["env"].as_array().unwrap() {
        command.env(
            pair["name"].as_str().unwrap(),
            pair["value"].as_str().unwrap(),
        );
    }
    let worker = thread::spawn(move || {
        capture(
            &mut command,
            Duration::from_secs(20),
            Limit::Complete(1 << 20),
            Leftovers::Stop,
            |_| false,
        )
        .unwrap()
    });
    (BufReader::new(us), worker)
}

#[track_caller]
fn read(stream: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    serde_json::from_str(&line)
        .unwrap_or_else(|_| panic!("expected one JSON-RPC message, got {line:?}"))
}

#[test]
fn signed_in_stdio_only_acp_lists_and_calls_until_sign_out() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let (origin, requests) = upstream();
    let signed_out = sign_in(root, &space_id(&project), &origin);
    let signed = Config::read(root).unwrap();
    let worker = Worker::start(root.into()).with_agent_tools(env!("CARGO_BIN_EXE_globe").into());
    let (mut owner, servers) = offered_servers(root, &project, &worker);
    let offer = servers.to_string();
    for private in [
        origin.as_str(),
        "access-private",
        "refresh-private",
        "client-private",
    ] {
        assert!(!offer.contains(private));
    }
    let projected = |name: &str| {
        servers
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == name)
            .unwrap()
    };
    let server = projected("inbox");
    assert_ne!(server["env"], projected("archive")["env"]);
    let initialize = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}
    }});
    let (mut stream, bridge) = launch(root, server);
    writeln!(stream.get_mut(), "{initialize}").unwrap();
    assert_eq!(read(&mut stream)["result"]["protocolVersion"], VERSION);
    writeln!(
        stream.get_mut(),
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        stream.get_mut(),
        "{}",
        json!({"jsonrpc":"2.0","id":"list","method":"tools/list"})
    )
    .unwrap();
    let tools = read(&mut stream);
    assert_eq!(tools["id"], "list");
    assert_eq!(tools["result"]["tools"][0]["name"], "unread");
    let call = json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"unread","arguments":{"limit":1}}});
    writeln!(stream.get_mut(), "{call}").unwrap();
    assert_eq!(
        read(&mut stream)["method"],
        "notifications/tools/list_changed"
    );
    let reply = read(&mut stream);
    assert_eq!(reply["id"], 3);
    assert_eq!(reply["result"]["content"][0]["text"], "one message");
    stream.get_mut().shutdown(Shutdown::Write).unwrap();
    let exit = bridge.join().unwrap();
    assert!(exit.status.success() && exit.stderr.is_empty());

    let (mut missing, bridge) = launch(root, projected("archive"));
    writeln!(missing.get_mut(), "{initialize}").unwrap();
    assert!(read(&mut missing)["error"].is_object());
    assert!(!bridge.join().unwrap().status.success());

    let (mut stream, bridge) = launch(root, server);
    writeln!(stream.get_mut(), "{initialize}").unwrap();
    assert_eq!(read(&mut stream)["result"]["protocolVersion"], VERSION);
    mcp_gateway::save(root, &signed, &signed_out).unwrap();
    writeln!(stream.get_mut(), "{call}").unwrap();
    let denied = read(&mut stream);
    assert_eq!(denied["id"], 3);
    assert!(denied["error"].is_object() && denied.get("result").is_none());
    assert!(!denied.to_string().contains(&origin));
    let exit = bridge.join().unwrap();
    assert!(!exit.status.success() && exit.stderr.is_empty());
    owner.shutdown();
    client(&origin)
        .unwrap()
        .get(format!("{origin}/done"))
        .call()
        .unwrap();
    requests.join().unwrap();
}
