//! End-to-end loopback wire tests. No credentials or projects from the host.
#[path = "wire/edit.rs"]
mod edit;
#[path = "wire/git.rs"]
mod git;
#[path = "wire/issues.rs"]
mod issues;

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use t3_client::{Command, Connection, Decision, Error, Event, ModelSelection};
use tungstenite::{
    Message, WebSocket,
    handshake::server::{Request, Response},
};

const WAIT: Duration = Duration::from_secs(12);
const TOKEN: &str = "fixture-session";

type Socket = WebSocket<TcpStream>;

fn environment() -> Value {
    json!({"environmentId":"fixture","label":"Fixture","serverVersion":"1.0","orchestrationProtocolVersion":2,"capabilities":{"attachmentUploads":true}})
}

fn summary(id: &str) -> Value {
    json!({
        "id":id, "title":"A thread", "projectId":"p", "status":"running",
        "activeRunId":"run-1","branch":"main", "runtimeMode":"approval-required",
        "modelSelection":{"instanceId":"devReplay","model":"approval"},
        "updatedAt":"2026-01-01T00:00:00.000Z"
    })
}

fn shell_snapshot() -> Value {
    json!({"kind":"snapshot","snapshot":{
        "snapshotSequence":100,"eventLogId":"log",
        "projects":[{"id":"p","title":"Project","workspaceRoot":"/fixture"}],
        "threads":[summary("t")],"archivedThreads":[summary("archived")]
    }})
}

fn thread_snapshot() -> Value {
    json!({"kind":"snapshot","snapshotSequence":100,"projection":{
        "thread":{"id":"t"},
        "providerSessions":[{"id":"s","providerInstanceId":"devReplay","status":"running","capabilities":{"turns":{"supportsActiveSteering":true}}}],
        "messages":[{"id":"m","threadId":"t","role":"assistant","text":"Start","streaming":true}],
        "runtimeRequests":[{"id":"old","kind":"command","status":"resolved","responseCapability":{"type":"live"}}],
        "turnItems":[{"type":"approval_request","requestId":"old","requestKind":"command","prompt":"Already answered"}]
    }})
}

fn event(sequence: u64, kind: &str, payload: Value) -> Value {
    json!({"kind":"event","sequence":sequence,"event":{"type":kind,"threadId":"t","payload":payload}})
}

fn message(sequence: u64, text: &str) -> Value {
    event(
        sequence,
        "message.updated",
        json!({"id":"m","threadId":"t","role":"assistant","text":text,"streaming":false}),
    )
}

fn request(socket: &mut Socket) -> Value {
    let data = socket.read().expect("client frame").into_data();
    serde_json::from_slice(&data).expect("Effect JSON")
}

fn send(socket: &mut Socket, data: Value) {
    socket
        .send(Message::text(data.to_string()))
        .expect("server frame");
}

fn chunk(socket: &mut Socket, id: &Value, values: Value) {
    send(
        socket,
        json!({"_tag":"Chunk","requestId":id,"values":values}),
    );
    assert_eq!(request(socket), json!({"_tag":"Ack","requestId":id}));
}

fn success(socket: &mut Socket, id: &Value, value: Value) {
    send(
        socket,
        json!({"_tag":"Exit","requestId":id,"exit":{"_tag":"Success","value":value}}),
    );
}

struct Server(TcpListener, String);

impl Server {
    fn listen() -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").expect("ephemeral loopback listener");
        let authority = socket.local_addr().expect("local address").to_string();
        Self(socket, authority)
    }

    fn endpoint(&self) -> String {
        format!("http://{}", self.0.local_addr().expect("local address"))
    }

    fn accept(&self) -> TcpStream {
        // A client can fail during setup, before it opens a socket (e.g. missing CA roots).
        // Bound the accept as well as the subsequent reads so joining the peer always ends.
        self.0.set_nonblocking(true).expect("nonblocking listener");
        let deadline = Instant::now() + WAIT;
        let stream = loop {
            match self.0.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "client did not connect within {WAIT:?}"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        };
        stream.set_nonblocking(false).expect("blocking stream");
        stream.set_read_timeout(Some(WAIT)).expect("bounded read");
        stream.set_write_timeout(Some(WAIT)).expect("bounded write");
        stream
    }

    fn http(&self, path: &str, status: &str, body: Value) -> (String, String) {
        self.respond(self.accept(), path, status, body)
    }

    fn respond(
        &self,
        stream: TcpStream,
        path: &str,
        status: &str,
        body: Value,
    ) -> (String, String) {
        let mut input = BufReader::new(stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(input.read_line(&mut headers).expect("HTTP request") > 0);
        }
        assert_eq!(
            headers.lines().next().expect("HTTP method"),
            format!("{path} HTTP/1.1")
        );
        let lower = headers.to_ascii_lowercase();
        assert!(
            lower.contains(&format!("\r\nhost: {}\r\n", self.1)),
            "wrong HTTP authority"
        );
        let len = lower
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .map_or(0, |v| v.parse().expect("body length"));
        let mut request = vec![0; len];
        input.read_exact(&mut request).expect("read form data");
        let json = body.to_string();
        write!(input.get_mut(),
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{json}", json.len()).expect("HTTP response");
        (lower, String::from_utf8(request).expect("form text"))
    }

    fn descriptor(&self) {
        let (headers, _) = self.http("GET /.well-known/t3/environment", "200 OK", environment());
        assert!(!headers.contains("authorization"));
    }

    fn socket(&self, writable: bool) -> Socket {
        let grants = if writable {
            json!([
                "orchestration:read",
                "orchestration:operate",
                "filesystem:read",
                "terminal:read",
                "terminal:operate"
            ])
        } else {
            json!(["orchestration:read"])
        };
        self.session(json!({"authenticated":true,"permissions":grants,"scopes":["orchestration:read","orchestration:operate"]}))
    }

    fn session(&self, session: Value) -> Socket {
        self.session_with_features(session, "")
    }

    fn session_with_features(&self, session: Value, features: &str) -> Socket {
        let status = format!("200 OK\r\nX-Orbit-Features: {features}");
        let (headers, _) = self.http("GET /api/auth/session", &status, session);
        assert!(headers.contains("authorization: bearer fixture-session\r\n"));
        // tungstenite requires its HTTP rejection body in the callback error type.
        #[allow(clippy::result_large_err)]
        let check = |request: &Request, response: Response| {
            assert_eq!(request.uri(), "/ws?orchestrationProtocol=2");
            assert_eq!(request.headers()["host"], self.1);
            assert_eq!(request.headers()["authorization"], "Bearer fixture-session");
            Ok(response)
        };
        tungstenite::accept_hdr(self.accept(), check).expect("WebSocket upgrade")
    }

    fn connect(&self, writable: bool) -> (Socket, Value) {
        Self::configure(self.socket(writable), environment())
    }

    fn configure(socket: Socket, descriptor: Value) -> (Socket, Value) {
        Self::configure_with(socket, json!({"environment":descriptor,"providers":[]}))
    }

    fn configure_with(mut socket: Socket, response: Value) -> (Socket, Value) {
        let config = request(&mut socket);
        assert_eq!(
            config,
            json!({"_tag":"Request","id":config["id"],"tag":"server.getConfig","payload":{},"headers":[]})
        );
        success(&mut socket, &config["id"], response);
        let shell = request(&mut socket);
        assert_eq!(shell["tag"], "orchestration.subscribeShell");
        chunk(
            &mut socket,
            &shell["id"],
            json!([
                shell_snapshot(),
                {"kind":"snapshot","snapshot":{"snapshotSequence":110,"projects":[],"threads":[]},"resolvedRepositoryIdentityRoots":["/fixture"]},
                {"kind":"synchronized"}
            ]),
        );
        (socket, shell["id"].clone())
    }
}

struct Client {
    connection: Connection,
    events: mpsc::Receiver<Event>,
}

impl Client {
    fn new(connection: Connection) -> Self {
        let (tx, events) = mpsc::sync_channel(8);
        let rx = connection.events().clone();
        thread::spawn(move || {
            while let Ok(event) = rx.recv_blocking() {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Self { connection, events }
    }

    fn next(&self) -> Event {
        self.events.recv_timeout(WAIT).expect("client event")
    }

    fn connected(&self, writable: bool) {
        let Event::Config(config) = self.next() else {
            panic!("expected server configuration")
        };
        assert_eq!(config.environment_id, "fixture");
        assert_eq!(config.can_operate, writable);
        let Event::Shell(shell) = self.next() else {
            panic!("expected shell")
        };
        assert_eq!(shell.threads.len(), 1);
        assert_eq!(shell.threads[0].id, "t");
        assert_eq!(shell.projects[0].workspace_root, "/fixture");
    }

    fn command(&self, command: Command) {
        self.connection.send(command).expect("queue command");
    }
}

#[test]
fn refuses_untrusted_origins_and_header_injection_before_opening_a_socket() {
    assert!(matches!(
        Connection::pair(
            "https://first.example",
            "https://second.example/pair#token=code"
        ),
        Err(Error::Authentication)
    ));
    for url in [
        "ws://example.org",
        "http://192.168.2.2:5000",
        "ws://localhost.example",
        "ws://[::ffff:c000:0201]",
    ] {
        assert!(matches!(
            Connection::connect(url, TOKEN),
            Err(Error::InsecureEndpoint)
        ));
        assert!(matches!(
            Connection::pair(url, TOKEN),
            Err(Error::InsecureEndpoint)
        ));
    }
    for url in [
        "https://token@example.org",
        "https://host/#token=abc",
        "https://host/ws?wsTicket=abc",
        "https://host:70000",
        "https://host/other",
        "ftp://localhost",
    ] {
        assert!(matches!(
            Connection::connect(url, TOKEN),
            Err(Error::InvalidEndpoint)
        ));
    }
    for token in ["", "x\r\nBad: header", "one two"] {
        assert!(matches!(
            Connection::connect("ws://localhost:1", token),
            Err(Error::Authentication)
        ));
    }
}

#[test]
fn protocol_or_environment_mismatch_stops_the_session() {
    let server = Server::listen();
    let host = server.endpoint();
    let task = thread::spawn(move || {
        let mut old = environment();
        old["orchestrationProtocolVersion"] = json!(1);
        let (headers, _) = server.http("GET /.well-known/t3/environment", "200 OK", old);
        assert!(!headers.contains("authorization"));
        server.descriptor();
        let mut socket = server.socket(true);
        let config = request(&mut socket);
        let mut other = environment();
        other["environmentId"] = json!("other");
        success(
            &mut socket,
            &config["id"],
            json!({"environment":other,"providers":[]}),
        );
    });
    let first = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    assert!(matches!(
        first.next(),
        Event::Disconnected(Error::Incompatible)
    ));
    let second = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    assert!(matches!(
        second.next(),
        Event::Disconnected(Error::EnvironmentChanged)
    ));
    task.join().expect("peer");
}

#[test]
fn bootstrap_form_is_not_redirected_and_does_not_leak_in_errors() {
    let server = Server::listen();
    let redirect = Server::listen();
    let host = server.endpoint();
    let location = format!(
        "307 Temporary Redirect\r\nLocation: {}/oauth/token",
        redirect.endpoint()
    );
    let task = thread::spawn(move || {
        server.descriptor();
        let (headers, form) = server.http(
            "POST /oauth/token",
            &location,
            json!({"message":"do-not-print"}),
        );
        assert!(headers.contains("application/x-www-form-urlencoded"));
        assert!(form.contains("subject_token=do-not-print"));
        assert!(!headers.contains("do-not-print"));
    });
    let client = Client::new(Connection::pair(&host, "do-not-print").expect("start"));
    let Event::Disconnected(error) = client.next() else {
        panic!("unexpected redirect")
    };
    assert_eq!(error, Error::Unavailable);
    assert!(!format!("{error:?} {error}").contains("do-not-print"));
    redirect
        .0
        .set_nonblocking(true)
        .expect("test redirect trap");
    assert!(matches!(redirect.0.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    task.join().expect("peer");
}

#[test]
fn pairing_uses_the_scoped_session_and_read_only_grants_override_legacy_scopes() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (headers, form) = server.http(
            "POST /oauth/token",
            "200 OK",
            json!({"token_type":"Bearer","access_token":TOKEN}),
        );
        assert!(!headers.contains("authorization"));
        assert!(form.contains("subject_token=pair-code"));
        assert!(form.contains(
            "subject_token_type=urn%3At3%3Aparams%3Aoauth%3Atoken-type%3Aenvironment-bootstrap"
        ));
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        assert_eq!(open["tag"], "orchestration.subscribeThread");
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
    });
    let link = format!("{host}/pair#token=pair-code");
    let client =
        Client::new(Connection::reconnect(&host, &link, true, "fixture").expect("start pairing"));
    client.connected(false);
    client.command(Command::Interrupt {
        thread_id: "t".into(),
        run_id: "run-1".into(),
    });
    assert!(matches!(
        client.next(),
        Event::Error(Error::PermissionDenied)
    ));
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    peer.join().expect("peer");
}

#[test]
fn subscriptions_apply_ordered_updates_and_ignore_late_frames_from_closed_threads() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, shell) = server.connect(true);
        let open = request(&mut socket);
        assert_eq!(open["tag"], "orchestration.subscribeThread");
        assert_eq!(open["payload"]["threadId"], "t");
        chunk(
            &mut socket,
            &open["id"],
            json!([thread_snapshot(), {"kind":"synchronized"}]),
        );
        chunk(
            &mut socket,
            &open["id"],
            json!([
                message(102, "Finished"),
                message(101, "stale"),
                event(103, "future.event", json!({}))
            ]),
        );
        let replaced = request(&mut socket);
        assert_eq!(replaced, json!({"_tag":"Interrupt","requestId":open["id"]}));
        let another = request(&mut socket);
        assert_eq!(another["payload"]["threadId"], "next");
        let mut next = thread_snapshot();
        next["projection"]["thread"]["id"] = json!("next");
        next["projection"]["messages"] = json!([]);
        send(
            &mut socket,
            json!([
                {"_tag":"Chunk","requestId":open["id"],"values":[message(104,"late")]},
                {"_tag":"Exit","requestId":open["id"],"exit":{"_tag":"Failure","cause":[{"_tag":"Interrupt"}]}},
                {"_tag":"Pong"}
            ]),
        );
        chunk(&mut socket, &another["id"], json!([next]));
        chunk(
            &mut socket,
            &shell,
            json!([
                {"kind":"thread.updated","sequence":102,"location":"active","thread":summary("next")},
                {"kind":"thread.removed","sequence":101,"threadId":"next","location":"active"},
                {"kind":"thread.updated","sequence":103,"location":"archive","thread":summary("t")},
                {"kind":"project.updated","sequence":104,"project":{"id":"p","title":"New project","workspaceRoot":"/fixture"}}
            ]),
        );
        assert_eq!(
            request(&mut socket),
            json!({"_tag":"Interrupt","requestId":another["id"]})
        );
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    client.connected(true);
    client.command(Command::Open("t".into()));
    let Event::Thread(first) = client.next() else {
        panic!("thread")
    };
    assert!(first.approvals.is_empty());
    assert!(first.messages[0].streaming);
    let Event::Thread(updated) = client.next() else {
        panic!("update")
    };
    assert_eq!(updated.messages.len(), 1);
    assert_eq!(updated.messages[0].text, "Finished");
    assert_eq!(first.messages[0].text, "Start");
    client.command(Command::Open("next".into()));
    assert!(
        matches!(client.next(),Event::Thread(view) if view.id=="next" && view.messages.is_empty())
    );
    let Event::Shell(changed) = client.next() else {
        panic!("shell update")
    };
    assert_eq!(changed.threads.len(), 1);
    assert_eq!(changed.threads[0].id, "next");
    assert_eq!(changed.projects[0].title, "New project");
    client.command(Command::Close);
    peer.join().expect("peer");
}

#[test]
fn dispatches_only_live_choices_and_targets_the_selected_run() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let open = request(&mut socket);
        chunk(
            &mut socket,
            &open["id"],
            json!([
                thread_snapshot(),
                event(
                    101,
                    "turn-item.updated",
                    json!({
                        "type":"approval_request","requestId":"q","requestKind":"command","prompt":"Run a test?",
                        "options":[
                            {"decision":"accept","label":"Allow"},
                            {"decision":"decline","label":"Decline"},
                            {"decision":"acceptAlways","label":"Remember","scope":"project"}
                        ]
                    })
                ),
                event(
                    102,
                    "runtime-request.updated",
                    json!({"id":"q","kind":"command","status":"pending","responseCapability":{"type":"live"}})
                )
            ]),
        );
        let answer = request(&mut socket);
        assert_eq!(answer["tag"], "orchestration.dispatchCommand");
        assert_eq!(answer["payload"]["type"], "runtime-request.respond");
        assert_eq!(answer["payload"]["decision"], "decline");
        assert_eq!(answer["payload"]["requestId"], "q");
        success(&mut socket, &answer["id"], json!({"sequence":103}));
        let stop = request(&mut socket);
        assert_eq!(stop["payload"]["type"], "run.interrupt");
        assert_eq!(stop["payload"]["runId"], "run-1");
        assert_eq!(stop["payload"]["holdQueue"], true);
        assert_ne!(answer["payload"]["commandId"], stop["payload"]["commandId"]);
        send(
            &mut socket,
            json!({"_tag":"Exit","requestId":stop["id"],"exit":{
                "_tag":"Failure","cause":[{"_tag":"Fail","error":{
                    "_tag":"EnvironmentAuthorizationError","message":"sensitive server detail","requiredScope":"orchestration:operate"
                }}]
            }}),
        );
        let message = request(&mut socket);
        assert_eq!(message["payload"]["type"], "message.dispatch");
        assert_eq!(message["payload"]["threadId"], "t");
        assert_eq!(message["payload"]["text"], "Hello");
        assert_eq!(message["payload"]["attachments"], json!([]));
        assert_eq!(
            message["payload"]["dispatchMode"],
            json!({"type":"queue_after_active"})
        );
        assert!(message["payload"].get("deliveryIntent").is_none());
        assert_eq!(
            message["payload"]["modelSelection"],
            json!({"instanceId":"devReplay","model":"multi-turn"})
        );
        assert_ne!(
            message["payload"]["messageId"],
            message["payload"]["commandId"]
        );
        success(&mut socket, &message["id"], json!({"sequence":104}));
        let launch = request(&mut socket);
        assert_eq!(launch["tag"], "orchestration.launchThread");
        assert_eq!(launch["payload"]["projectId"], "p");
        assert_eq!(launch["payload"]["runtimeMode"], "approval-required");
        assert_eq!(
            launch["payload"]["modelSelection"],
            json!({"instanceId":"devReplay","model":"approval"})
        );
        assert_eq!(launch["payload"]["initialMessage"]["text"], "Start");
        assert_eq!(
            launch["payload"]["workspaceStrategy"],
            json!({"type":"worktree", "baseRef":"HEAD"})
        );
        success(
            &mut socket,
            &launch["id"],
            json!({"threadId":"new-thread","resumed":false}),
        );
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    client.connected(true);
    client.command(Command::Open("t".into()));
    let Event::Thread(thread) = client.next() else {
        panic!("thread detail")
    };
    assert_eq!(thread.approvals.len(), 1);
    assert_eq!(thread.approvals[0].prompt, "Run a test?");
    assert_eq!(thread.approvals[0].options.len(), 2);
    let answer = |decision| Command::Respond {
        thread_id: "t".into(),
        request_id: "q".into(),
        decision,
    };
    client.command(answer(Decision::AcceptAlways));
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(answer(Decision::Decline));
    assert!(matches!(client.next(), Event::Thread(view) if view.approvals.is_empty()));
    assert!(matches!(client.next(), Event::Accepted{thread_id} if thread_id=="t"));
    client.command(answer(Decision::Accept));
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(Command::Interrupt {
        thread_id: "t".into(),
        run_id: "previous-run".into(),
    });
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(Command::Interrupt {
        thread_id: "t".into(),
        run_id: "run-1".into(),
    });
    assert!(matches!(
        client.next(),
        Event::Error(Error::PermissionDenied)
    ));
    let mut changed = summary("t");
    changed["runtimeMode"] = json!("full-access");
    client.command(Command::Send {
        images: Vec::new(),
        steer: None,
        thread: std::sync::Arc::new(serde_json::from_value(changed).expect("updated thread")),
        model_selection: None,
        text: "Stale".into(),
    });
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    let mut moved = summary("t");
    moved["worktreePath"] = json!("/remote/other");
    client.command(Command::Send {
        images: Vec::new(),
        steer: None,
        thread: std::sync::Arc::new(serde_json::from_value(moved).expect("moved thread")),
        model_selection: None,
        text: "Different checkout".into(),
    });
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(Command::Send {
        images: Vec::new(),
        steer: None,
        thread: std::sync::Arc::new(serde_json::from_value(summary("t")).expect("thread summary")),
        model_selection: Some(ModelSelection::new("devReplay", "multi-turn")),
        text: "Hello".into(),
    });
    assert!(matches!(client.next(),Event::Accepted {thread_id} if thread_id=="t"));
    client.command(Command::Launch {
        images: Vec::new(),
        plan: false,
        project_id: "p".into(),
        title: "Launch".into(),
        workspace: t3_client::Workspace::Worktree,
        model_selection: ModelSelection::new("devReplay", "approval"),
        text: "Start".into(),
    });
    assert!(matches!(client.next(),Event::Launched(id) if id=="new-thread"));
    peer.join().expect("peer");
}

#[test]
fn https_refuses_a_plaintext_peer_without_sending_a_token() {
    let server = Server::listen();
    let host = server.endpoint().replace("http://", "https://");
    let peer = thread::spawn(move || {
        let mut socket = server.accept();
        let mut data = [0; 4096];
        let len = socket.read(&mut data).expect("ClientHello");
        assert_eq!(data[0], 22);
        assert!(
            !data[..len]
                .windows(TOKEN.len())
                .any(|part| part == TOKEN.as_bytes())
        );
        socket
            .write_all(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("invalid TLS");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    assert!(matches!(
        client.next(),
        Event::Disconnected(Error::Unavailable)
    ));
    peer.join().expect("peer");
}

#[test]
fn older_messages_and_work_join_the_live_thread_without_replaying_prompts() {
    use t3_client::History;
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        assert_eq!(open["payload"]["acceptBoundedSnapshot"], true);
        let mut snapshot = thread_snapshot();
        snapshot["hasMoreHistory"] = json!(true);
        snapshot["historyCursor"] = json!("page.2");
        snapshot["projection"]["thread"]["forkedFrom"] =
            json!({"type":"run","threadId":"parent","runId":"prior"});
        chunk(&mut socket, &open["id"], json!([snapshot]));
        server.descriptor();
        chunk(&mut socket, &open["id"], json!([message(101, "Live")]));
        let (headers,_)=server.http("GET /api/orchestration/threads/t/history?cursor=page.2","200 OK",json!({
            "snapshotSequence":301,"hasMoreHistory":true,"nextCursor":"page.1",
            "messages":[{"id":"old","threadId":"t","role":"user","text":"Earlier","streaming":false},
                {"id":"m","threadId":"t","role":"assistant","text":"Stale","streaming":false}],
            "items":[{"sourceThreadId":"t","item":{"type":"user_message","threadId":"t","messageId":"old","text":"Earlier","ordinal":5}},
                {"sourceThreadId":"t","item":{"type":"assistant_message","threadId":"t","messageId":"m","text":"","textOmitted":true}},
                {"sourceThreadId":"t","item":{"id":"cmd","threadId":"t","status":"completed","type":"command_execution","input":"ls"}},
                {"sourceThreadId":"t","item":{"type":"approval_request","requestId":"old","requestKind":"command","prompt":"old prompt"}}]
        }));
        assert!(headers.contains("authorization: bearer fixture-session\r\n"));
        assert!(headers.contains("x-t3-orchestration-protocol: 2\r\n"));
        server.descriptor();
        server.http("GET /api/orchestration/threads/t/history?cursor=page.1","200 OK",json!({
            "snapshotSequence":302,"hasMoreHistory":false,"nextCursor":null,
            "items":[
                {"sourceThreadId":"parent","sourceItemId":"question","visibility":"inherited","item":{
                    "type":"user_message","id":"question","threadId":"parent","messageId":"first","text":"First","runId":"prior",
                    "attachments":[{"id":"file","type":"image","name":"graph.png","mimeType":"image/png","sizeBytes":50}]}},
                {"sourceThreadId":"parent","sourceItemId":"cmd","visibility":"inherited","item":{
                    "type":"command_execution","id":"cmd","threadId":"parent","status":"completed","input":"pwd"}},
                {"sourceThreadId":"parent","sourceItemId":"fork","visibility":"synthetic","item":{
                    "type":"fork","id":"fork","threadId":"t","status":"completed","targetThreadId":"t","source":{"type":"run","threadId":"parent","runId":"prior"}}},
                {"sourceThreadId":"t","sourceItemId":"reply","visibility":"local","item":{
                    "type":"assistant_message","id":"reply","threadId":"t","messageId":"reply","text":"Answer","streaming":false,"ordinal":3,"phase":"final_answer"}}
            ]
        }));
        let refresh = request(&mut socket);
        assert_eq!(refresh["tag"], "server.getConfig");
        snapshot["snapshotSequence"] = json!(103);
        snapshot["projection"]["messages"][0]["text"] = json!("Completed");
        chunk(&mut socket, &open["id"], json!([snapshot]));
        success(
            &mut socket,
            &refresh["id"],
            json!({"environment":environment(),"providers":[]}),
        );
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
    client.connected(false);
    client.command(Command::Open("t".into()));
    let read = || {
        let Event::Thread(thread) = client.next() else {
            panic!("thread detail")
        };
        thread
    };
    assert_eq!(read().history, History::Available);
    client.command(Command::LoadEarlier("t".into()));
    assert_eq!(read().history, History::Loading);
    let live = read();
    assert_eq!(live.messages[0].text, "Live");
    let joined = read();
    assert_eq!(
        joined
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["Earlier", "Live"]
    );
    assert_eq!(joined.activity[0].id, "cmd");
    assert_eq!(joined.messages[0].item.ordinal, Some(5));
    assert!(joined.approvals.is_empty());
    assert_eq!(joined.history, History::Available);
    client.command(Command::LoadEarlier("t".into()));
    assert_eq!(read().history, History::Loading);
    let all = read();
    assert_eq!(all.history, History::Complete);
    assert_eq!(all.messages[0].text, "First");
    assert_eq!(all.messages[0].thread_id, "parent");
    assert_eq!(all.messages[0].role, "user");
    assert_eq!(all.messages[0].run_id.as_deref(), Some("prior"));
    assert_eq!(all.messages[0].attachments[0].name, "graph.png");
    assert_eq!(all.messages[1].text, "Answer");
    assert_eq!(all.messages[1].role, "assistant");
    assert_eq!(all.messages[1].item.phase, t3_client::MessagePhase::Final);
    assert_eq!(all.activity[0].thread_id, "parent");
    assert_eq!(all.activity[1].thread_id, "t");
    client.command(Command::RefreshModels);
    let updated = read();
    assert_eq!(updated.history, History::Complete);
    assert_eq!(updated.messages.len(), 4);
    assert_eq!(updated.messages[0].text, "First");
    assert_eq!(updated.messages[3].text, "Completed");
    assert!(matches!(client.next(), Event::Models(Ok(_))));
    client.command(Command::Close);
    peer.join().expect("test peer");
}

#[test]
fn rollback_during_load_earlier_discards_the_old_page_and_reloads_the_window() {
    use t3_client::History;
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        snapshot["hasMoreHistory"] = json!(true);
        snapshot["historyCursor"] = json!("before");
        let mut run = json!({"id":"r","threadId":"t","status":"completed","userMessageId":"u"});
        let mut checkpoint = json!({"id":"cp","threadId":"t","appRunOrdinal":2,"status":"ready"});
        snapshot["projection"]["runs"] = json!([run]);
        snapshot["projection"]["checkpoints"] = json!([checkpoint]);
        snapshot["projection"]["messages"] = json!([
            {"id":"kept","threadId":"t","runId":"first","role":"assistant","text":"Kept","streaming":false},
            {"id":"u","threadId":"t","runId":"r","role":"user","text":"Question","streaming":false},
            {"id":"m","threadId":"t","runId":"r","role":"assistant","text":"Answer","streaming":false}
        ]);
        snapshot["projection"]["turnItems"] = json!([
            {"type":"dynamic_tool","id":"cmd","threadId":"t","runId":"r","status":"completed","toolName":"Shell"}
        ]);
        chunk(&mut socket, &open["id"], json!([snapshot]));
        server.descriptor();
        let late = server.accept();
        checkpoint["status"] = json!("stale");
        run["status"] = json!("rolled_back");
        chunk(
            &mut socket,
            &open["id"],
            json!([event(101, "checkpoint.captured", checkpoint.clone())]),
        );
        chunk(
            &mut socket,
            &open["id"],
            json!([event(102, "run.updated", run.clone())]),
        );
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
        let refresh = request(&mut socket);
        assert_eq!(refresh["tag"], "orchestration.subscribeThread");
        assert_eq!(refresh["payload"]["threadId"], "t");
        snapshot["snapshotSequence"] = json!(102);
        snapshot["projection"]["runs"] = json!([run]);
        snapshot["projection"]["checkpoints"] = json!([checkpoint]);
        snapshot["historyCursor"] = json!("after");
        chunk(&mut socket, &refresh["id"], json!([snapshot]));
        server.respond(late,"GET /api/orchestration/threads/t/history?cursor=before","200 OK",json!({
            "snapshotSequence":100,"hasMoreHistory":false,"nextCursor":null,"items":[],
            "messages":[{"id":"late","threadId":"t","role":"assistant","text":"Discarded","streaming":false}]
        }));
        server.descriptor();
        server.http("GET /api/orchestration/threads/t/history?cursor=after","200 OK",json!({
            "snapshotSequence":102,"hasMoreHistory":false,"nextCursor":null,
            "items":[{"sourceThreadId":"t","item":{"type":"user_message","threadId":"t","messageId":"earlier","text":"Earlier"}}]
        }));
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect"));
    client.connected(false);
    client.command(Command::Open("t".into()));
    let read = || {
        let Event::Thread(thread) = client.next() else {
            panic!("thread detail")
        };
        thread
    };
    let initial = read();
    assert_eq!(initial.messages.len(), 3);
    assert_eq!(initial.activity.len(), 1);
    assert!(initial.reviewable_turns().contains(&2));
    client.command(Command::LoadEarlier("t".into()));
    assert_eq!(read().history, History::Loading);
    assert!(read().reviewable_turns().is_empty());
    let rewound = read();
    assert_eq!(rewound.messages.len(), 1);
    assert_eq!(rewound.messages[0].text, "Kept");
    assert!(rewound.activity.is_empty());
    assert!(rewound.reviewable_turns().is_empty());
    let refreshed = read();
    assert_eq!(refreshed.history, History::Available);
    assert_eq!(refreshed.messages.len(), 1);
    assert!(refreshed.activity.is_empty());
    client.command(Command::LoadEarlier("t".into()));
    assert_eq!(read().history, History::Loading);
    let all = read();
    assert_eq!(all.history, History::Complete);
    assert_eq!(
        all.messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["Earlier", "Kept"]
    );
    client.command(Command::Close);
    peer.join().expect("test peer");
}

#[test]
fn history_rejects_foreign_rows_and_late_pages_after_the_subscription_closes() {
    use t3_client::History;
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        snapshot["hasMoreHistory"] = json!(true);
        snapshot["historyCursor"] = json!("page1");
        snapshot["projection"]["thread"]["forkedFrom"] =
            json!({"type":"run","threadId":"parent","runId":"prior"});
        chunk(&mut socket, &open["id"], json!([snapshot]));
        server.descriptor();
        server.http("GET /api/orchestration/threads/t/history?cursor=page1","200 OK",json!({
            "snapshotSequence":101,"hasMoreHistory":false,"nextCursor":null,"items":[],
            "messages":[{"id":"old","threadId":"other","role":"user","text":"Foreign","streaming":false}]
        }));
        for invalid in [
            json!({"sourceThreadId":"other","sourceItemId":"x","visibility":"inherited","item":{
                "type":"user_message","threadId":"other","id":"x","messageId":"foreign","text":"Foreign"}}),
            json!({"sourceThreadId":"parent","sourceItemId":"x","visibility":"inherited","item":{
                "type":"user_message","threadId":"other","id":"x","messageId":"foreign","text":"Foreign"}}),
            json!({"sourceThreadId":"t","sourceItemId":"x","visibility":"local","item":{
                "type":"user_message","threadId":"t","id":"x","messageId":"missing","text":"","textOmitted":true}}),
        ] {
            server.descriptor();
            server.http("GET /api/orchestration/threads/t/history?cursor=page1","200 OK",json!({
                "snapshotSequence":101,"hasMoreHistory":false,"nextCursor":null,"items":[invalid]
            }));
        }
        server.descriptor();
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
        server.http("GET /api/orchestration/threads/t/history?cursor=page1","200 OK",json!({
            "snapshotSequence":102,"hasMoreHistory":false,"nextCursor":null,"items":[],
            "messages":[{"id":"old","threadId":"t","role":"user","text":"Earlier","streaming":false}]
        }));
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
    client.connected(false);
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    for _ in 0..4 {
        client.command(Command::LoadEarlier("t".into()));
        assert!(matches!(client.next(),Event::Thread(t) if t.history==History::Loading));
        assert!(
            matches!(client.next(),Event::Thread(t) if t.history==History::Failed(Error::Protocol) && t.messages.len()==1)
        );
    }
    client.command(Command::LoadEarlier("t".into()));
    assert!(matches!(client.next(),Event::Thread(t) if t.history==History::Loading));
    client.command(Command::Close);
    client.command(Command::Open("t".into()));
    assert!(
        matches!(client.next(),Event::Thread(t) if t.history==History::Complete && t.messages.len()==1)
    );
    assert!(matches!(client.next(), Event::Disconnected(Error::Closed)));
    peer.join().expect("test peer");
}

#[test]
fn a_replaced_history_endpoint_never_receives_the_session_or_cursor() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        snapshot["hasMoreHistory"] = json!(true);
        snapshot["historyCursor"] = json!("private-cursor");
        chunk(&mut socket, &open["id"], json!([snapshot]));
        let mut replaced = environment();
        replaced["environmentId"] = json!("replaced");
        let (headers, _) = server.http("GET /.well-known/t3/environment", "200 OK", replaced);
        assert!(!headers.contains("authorization") && !headers.contains("private-cursor"));
        let _ = socket.read();
        server
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
    client.connected(false);
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    client.command(Command::LoadEarlier("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    assert!(matches!(
        client.next(),
        Event::Disconnected(Error::EnvironmentChanged)
    ));
    assert!(client.connection.take_recovery().is_none());
    let server = peer.join().expect("test peer");
    server
        .0
        .set_nonblocking(true)
        .expect("nonblocking listener");
    assert!(matches!(server.0.accept(), Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
}

#[test]
fn a_foreign_message_never_replaces_the_open_transcript() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let mut foreign = message(101, "another conversation");
        foreign["event"]["payload"]["threadId"] = json!("elsewhere");
        send(
            &mut socket,
            json!({"_tag":"Chunk","requestId":open["id"],"values":[foreign]}),
        );
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    client.connected(true);
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(view) if view.id=="t"));
    assert!(matches!(
        client.next(),
        Event::Disconnected(Error::Protocol)
    ));
    assert_eq!(client.connection.send(Command::Close), Err(Error::Closed));
    peer.join().expect("peer");
}

#[test]
fn saved_routes_use_canonical_https_and_exclude_secrets() {
    use t3_client::direct_origin;
    assert_eq!(
        direct_origin("wss://HOST.tail.ts.net/ws").expect("Tailscale HTTPS address"),
        "https://host.tail.ts.net:443"
    );
    assert_eq!(
        direct_origin("ws://localhost:3133/ws").expect("loopback address"),
        "http://127.0.0.1:3133"
    );
    for url in [
        "http://host.tail.ts.net",
        "https://secret@host",
        "https://host/pair#token=secret",
        "https://host/ws?token=secret",
        "https://host/path",
    ] {
        assert!(direct_origin(url).is_err());
    }
}

#[test]
fn saved_routes_recheck_identity_and_grants_before_restoring_their_own_session() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut first, _) = server.connect(true);
        let _ = first.read();
        server.descriptor();
        let (mut next, _) = server.connect(false);
        let _ = next.read();
        let mut replaced = environment();
        replaced["environmentId"] = json!("unrelated");
        let (headers, _) = server.http("GET /.well-known/t3/environment", "200 OK", replaced);
        assert!(!headers.contains("authorization"));
        server
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
    client.connected(true);
    let route = client.connection.park().expect("signed-in route");
    let client = Client::new(route.reconnect().expect("reconnect to saved route"));
    client.connected(false);
    let route = client.connection.park().expect("signed-in route");
    let client = Client::new(route.reconnect().expect("reconnect to saved route"));
    assert!(matches!(
        client.next(),
        Event::Disconnected(Error::EnvironmentChanged)
    ));
    assert!(client.connection.park().is_none());
    let server = peer.join().expect("test peer");
    server
        .0
        .set_nonblocking(true)
        .expect("nonblocking listener");
    assert!(matches!(server.0.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

#[test]
fn reconnect_checks_the_public_environment_before_disclosing_either_credential() {
    for pairing in [false, true] {
        let server = Server::listen();
        let host = server.endpoint();
        let peer = thread::spawn(move || {
            server.descriptor();
            server
        });
        let client =
            Client::new(Connection::reconnect(&host, TOKEN, pairing, "previous").expect("start"));
        assert!(matches!(
            client.next(),
            Event::Disconnected(Error::EnvironmentChanged)
        ));
        let server = peer.join().expect("descriptor");
        server
            .0
            .set_nonblocking(true)
            .expect("check for additional requests");
        assert!(matches!(server.0.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    }
}

#[test]
fn ssh_uses_the_remote_authority_for_pairing_recovery_and_history_until_revoked() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use t3_client::History;
    let mut server = Server::listen();
    let remote = Server::listen();
    server.1 = remote.1.clone();
    let revoked = Arc::new(AtomicBool::new(false));
    let forward = t3_client::SshForward {
        local_port: server.0.local_addr().expect("local address").port(),
        remote_port: remote.0.local_addr().expect("local address").port(),
        revoked: revoked.clone(),
    };
    let peer = thread::spawn(move || {
        server.descriptor();
        let (_, form) = server.http(
            "POST /oauth/token",
            "200 OK",
            json!({"token_type":"Bearer","access_token":TOKEN}),
        );
        assert!(form.contains("subject_token=ssh-code"));
        drop(server.connect(false));
        server.descriptor();
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        snapshot["hasMoreHistory"] = json!(true);
        snapshot["historyCursor"] = json!("page");
        chunk(&mut socket, &open["id"], json!([snapshot]));
        server.descriptor();
        server.http("GET /api/orchestration/threads/t/history?cursor=page","200 OK",json!({
            "snapshotSequence":101,"hasMoreHistory":false,"nextCursor":null,"items":[],
            "messages":[{"id":"old","threadId":"t","role":"user","text":"Earlier","streaming":false}]
        }));
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
        server
    });
    let first = Client::new(Connection::pair_ssh(forward, "ssh-code").expect("pair through SSH"));
    first.connected(false);
    assert!(matches!(first.next(), Event::Disconnected(Error::Closed)));
    let retry = first
        .connection
        .take_recovery()
        .expect("recoverable SSH session");
    let second = Client::new(retry.reconnect().expect("reconnect through SSH"));
    second.connected(false);
    second.command(Command::Open("t".into()));
    assert!(matches!(second.next(),Event::Thread(t) if t.history == History::Available));
    second.command(Command::LoadEarlier("t".into()));
    assert!(matches!(second.next(),Event::Thread(t) if t.history == History::Loading));
    assert!(matches!(second.next(),Event::Thread(t) if t.messages[0].text == "Earlier"));
    second.command(Command::Close);
    assert!(matches!(second.next(), Event::Disconnected(Error::Closed)));
    let server = peer.join().expect("test peer");
    let retry = second
        .connection
        .take_recovery()
        .expect("recoverable SSH session");
    revoked.store(true, Ordering::Release);
    assert!(matches!(retry.reconnect(), Err(Error::Closed)));
    server
        .0
        .set_nonblocking(true)
        .expect("nonblocking listener");
    assert!(matches!(server.0.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

#[test]
fn recovery_uses_the_exchanged_session_and_never_repeats_an_unacknowledged_command() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (_, form) = server.http(
            "POST /oauth/token",
            "200 OK",
            json!({"token_type":"Bearer", "access_token":TOKEN}),
        );
        assert!(form.contains("subject_token=one-time-code"));
        let (mut socket, _) = server.connect(true);
        assert_eq!(request(&mut socket)["payload"]["type"], "run.interrupt");
        drop(socket);
        server.descriptor();
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        assert_eq!(open["tag"], "orchestration.subscribeThread");
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        drop(socket);
        let mut changed = environment();
        changed["environmentId"] = json!("replacement");
        let (headers, _) = server.http("GET /.well-known/t3/environment", "200 OK", changed);
        assert!(!headers.contains("authorization"));
        server
    });
    let first = Client::new(Connection::pair(&host, "one-time-code").expect("start"));
    first.connected(true);
    assert!(first.connection.take_recovery().is_none());
    first.command(Command::Interrupt {
        thread_id: "t".into(),
        run_id: "run-1".into(),
    });
    assert!(matches!(first.next(), Event::Disconnected(Error::Closed)));
    let recovery = first.connection.take_recovery().expect("in-memory session");
    assert!(first.connection.take_recovery().is_none());
    assert_eq!(first.connection.send(Command::Close), Err(Error::Closed));
    let second = Client::new(recovery.reconnect().expect("reconnect"));
    second.connected(false);
    second.command(Command::Open("t".into()));
    assert!(matches!(second.next(), Event::Thread(_)));
    assert!(matches!(second.next(), Event::Disconnected(Error::Closed)));
    let recovery = second.connection.take_recovery().expect("same environment");
    let third = Client::new(recovery.reconnect().expect("retry"));
    assert!(matches!(
        third.next(),
        Event::Disconnected(Error::EnvironmentChanged)
    ));
    assert!(third.connection.take_recovery().is_none());
    let server = peer.join().expect("replacement descriptor");
    server
        .0
        .set_nonblocking(true)
        .expect("check for additional requests");
    assert!(matches!(server.0.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

#[test]
fn managing_a_thread_requires_the_grant_and_the_same_server_selection() {
    use t3_client::ThreadChange;
    let server = Server::listen();
    let host = server.endpoint();
    let cases = [(false, Some(true)), (true, None), (true, Some(false))];
    let peer = thread::spawn(move || {
        for (writable, groups) in cases {
            let mut descriptor = environment();
            descriptor["capabilities"] = json!({"inlineMessageContext":true,"threadPinning":true});
            if groups.is_some() {
                descriptor["capabilities"]["threadGroups"] = json!(true);
            }
            server.http(
                "GET /.well-known/t3/environment",
                "200 OK",
                descriptor.clone(),
            );
            let mut config = json!({"environment":descriptor,"providers":[]});
            if let Some(enabled) = groups {
                config["settings"] = json!({"threadGroupsEnabled":enabled});
            }
            let (mut socket, shell) = Server::configure_with(server.socket(writable), config);
            let open = request(&mut socket);
            assert_eq!(open["tag"], "orchestration.subscribeThread");
            chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
            if writable {
                let rename = request(&mut socket);
                assert_eq!(rename["tag"], "orchestration.dispatchCommand");
                let id = &rename["payload"]["commandId"];
                assert!(uuid::Uuid::parse_str(id.as_str().expect("command id")).is_ok());
                assert_eq!(
                    rename["payload"],
                    json!({
                        "type":"thread.metadata.update","commandId":id,"threadId":"t","title":"New title"
                    })
                );
                success(&mut socket, &rename["id"], json!({"sequence":101}));
                let mut row = summary("t");
                row["title"] = json!("New title");
                chunk(
                    &mut socket,
                    &shell,
                    json!([{
                        "kind":"thread.updated","sequence":101,"location":"active","thread":row
                    }]),
                );
                let pin = request(&mut socket);
                assert_eq!(
                    pin["payload"],
                    json!({
                        "type":"thread.pin","commandId":pin["payload"]["commandId"],"threadId":"t"
                    })
                );
                assert_ne!(id, &pin["payload"]["commandId"]);
                success(&mut socket, &pin["id"], json!({"sequence":102}));
            }
            assert_eq!(request(&mut socket)["_tag"], "Interrupt");
        }
    });
    for (writable, groups) in cases {
        let c = Client::new(Connection::connect(&host, TOKEN).expect("start"));
        assert!(matches!(c.next(), Event::Config(config)
            if !config.threads.grouping && config.threads.show_groups == groups.unwrap_or(false)));
        let Event::Shell(shell) = c.next() else {
            panic!("active shell")
        };
        let original = shell.threads[0].clone();
        c.command(Command::Open("t".into()));
        assert!(matches!(c.next(), Event::Thread(_)));
        let change = |change| {
            c.command(Command::Manage {
                thread: original.clone(),
                change,
            })
        };
        change(ThreadChange::SetGroup(None));
        if writable {
            assert!(matches!(c.next(), Event::Error(Error::Unsupported)));
        } else {
            assert!(matches!(c.next(), Event::Error(Error::PermissionDenied)));
        }
        change(ThreadChange::Rename("  New title  ".into()));
        if writable {
            assert!(matches!(c.next(), Event::Accepted{thread_id} if thread_id=="t"));
            let Event::Shell(updated) = c.next() else {
                panic!("rename update")
            };
            assert_eq!(updated.threads[0].title, "New title");
            change(ThreadChange::Rename("stale".into()));
            assert!(matches!(c.next(), Event::Error(Error::StaleSelection)));
            c.command(Command::Manage {
                thread: updated.threads[0].clone(),
                change: ThreadChange::Pin,
            });
            assert!(matches!(c.next(), Event::Accepted{thread_id} if thread_id=="t"));
        } else {
            assert!(matches!(c.next(), Event::Error(Error::PermissionDenied)));
        }
        c.command(Command::Close);
    }
    peer.join().expect("server");
}

#[test]
fn archive_and_restore_use_the_archive_query_and_ignore_rows_that_are_live_again() {
    use t3_client::ThreadChange;
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut descriptor = environment();
        descriptor["capabilities"]["inlineMessageContext"] = json!(true);
        server.http(
            "GET /.well-known/t3/environment",
            "200 OK",
            descriptor.clone(),
        );
        let (mut socket, shell) = Server::configure(server.socket(true), descriptor);
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let mut row = summary("t");
        row["activeRunId"] = Value::Null;
        row["status"] = json!("completed");
        chunk(
            &mut socket,
            &shell,
            json!([{
                "kind":"thread.updated","sequence":101,"location":"active","thread":row
            }]),
        );
        let archive = request(&mut socket);
        assert_eq!(archive["payload"]["type"], "thread.archive");
        assert_eq!(archive["payload"]["threadId"], "t");
        success(&mut socket, &archive["id"], json!({"sequence":102}));
        chunk(
            &mut socket,
            &shell,
            json!([{
                "kind":"thread.removed","sequence":102,"location":"active","threadId":"t"
            }]),
        );
        let list = request(&mut socket);
        assert_eq!(list["tag"], "orchestration.getArchivedShellSnapshot");
        assert_eq!(list["payload"], json!({}));
        row["archivedAt"] = json!("2026-01-01T12:00:00.000Z");
        row["group"] = json!({"id":"qa","name":"QA"});
        success(
            &mut socket,
            &list["id"],
            json!({
                "schemaVersion":1,"snapshotSequence":102,"projects":[],"threads":[row]
            }),
        );
        let restore = request(&mut socket);
        assert_eq!(restore["payload"]["type"], "thread.unarchive");
        assert_eq!(restore["payload"]["threadId"], "t");
        success(&mut socket, &restore["id"], json!({"sequence":103}));
        row["archivedAt"] = Value::Null;
        chunk(
            &mut socket,
            &shell,
            json!([{
                "kind":"thread.updated","sequence":103,"location":"active","thread":row
            }]),
        );
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let c = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    c.connected(true);
    c.command(Command::Open("t".into()));
    assert!(matches!(c.next(), Event::Thread(_)));
    let Event::Shell(active) = c.next() else {
        panic!("completed")
    };
    c.command(Command::Manage {
        thread: active.threads[0].clone(),
        change: ThreadChange::Archive,
    });
    assert!(matches!(c.next(), Event::Accepted { .. }));
    assert!(matches!(c.next(), Event::Shell(v) if v.threads.is_empty()));
    c.command(Command::ReadArchive);
    let Event::Archive(Ok(rows)) = c.next() else {
        panic!("archive")
    };
    assert_eq!(rows.threads.len(), 1);
    assert!(rows.threads[0].placement.group.is_none());
    let restore = Command::Manage {
        thread: rows.threads[0].clone(),
        change: ThreadChange::Unarchive,
    };
    c.command(restore.clone());
    assert!(matches!(c.next(), Event::Accepted { .. }));
    assert!(matches!(c.next(), Event::Shell(v) if v.threads[0].id=="t"));
    c.command(restore);
    assert!(matches!(c.next(), Event::Error(Error::StaleSelection)));
    c.command(Command::Close);
    peer.join().expect("server");
}

#[test]
fn uncertain_delivery_and_malformed_receipts_are_never_accepted_or_replayed() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let first = request(&mut socket);
        assert_eq!(first["payload"]["type"], "run.interrupt");
        send(
            &mut socket,
            json!({
                "_tag":"Exit","requestId":first["id"],"exit":{"_tag":"Failure","cause":[
                    {"_tag":"Fail","error":{"_tag":"OrchestrationV2DispatchCommandError",
                     "commandId":first["payload"]["commandId"],"commandType":"run.interrupt",
                     "message":"Delivery is uncertain. Check the thread before retrying."}}
                ]}
            }),
        );
        let open = request(&mut socket);
        assert_eq!(open["tag"], "orchestration.subscribeThread");
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let second = request(&mut socket);
        assert_eq!(second["payload"]["type"], "run.interrupt");
        assert_ne!(
            second["payload"]["commandId"],
            first["payload"]["commandId"]
        );
        success(&mut socket, &second["id"], json!({"sequence":null}));
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    client.connected(true);
    let stop = || Command::Interrupt {
        thread_id: "t".into(),
        run_id: "run-1".into(),
    };
    client.command(stop());
    assert!(matches!(client.next(), Event::Error(Error::Uncertain)));
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    client.command(stop());
    assert!(matches!(client.next(), Event::Error(Error::Uncertain)));
    client.command(Command::Close);
    peer.join().expect("server");
}

#[test]
fn a_detail_subscription_failure_is_not_a_mutation_result() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let read = request(&mut socket);
        chunk(&mut socket, &read["id"], json!([thread_snapshot()]));
        let mutation = request(&mut socket);
        assert_eq!(mutation["payload"]["type"], "run.interrupt");
        send(
            &mut socket,
            json!({
                "_tag":"Exit","requestId":read["id"],"exit":{"_tag":"Failure","cause":[
                    {"_tag":"Fail","error":{"_tag":"OrchestrationV2GetThreadProjectionError","threadId":"t"}}
                ]}
            }),
        );
        success(&mut socket, &mutation["id"], json!({"sequence":101}));
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    client.connected(true);
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    client.command(Command::Interrupt {
        thread_id: "t".into(),
        run_id: "run-1".into(),
    });
    assert!(
        matches!(client.next(), Event::ThreadEnded{thread_id, error: Error::Rejected} if thread_id == "t")
    );
    assert!(matches!(client.next(), Event::Accepted{thread_id} if thread_id=="t"));
    peer.join().expect("server");
}

#[test]
fn live_group_settings_hide_and_restore_membership_without_changing_the_grant() {
    use t3_client::ThreadChange;
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        for writable in [true, false] {
            let mut descriptor = environment();
            descriptor["capabilities"] = json!({"threadGroups":true,"threadPinning":true});
            server.http(
                "GET /.well-known/t3/environment",
                "200 OK",
                descriptor.clone(),
            );
            let config = json!({"environment":descriptor,"providers":[],"settings":{"threadGroupsEnabled":false}});
            let (mut socket, shell) =
                Server::configure_with(server.socket(writable), config.clone());
            let open = request(&mut socket);
            chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
            let mut row = summary("t");
            row["group"] = json!({"id":"qa","name":"QA"});
            chunk(
                &mut socket,
                &shell,
                json!([{
                    "kind":"thread.updated","sequence":101,"location":"active","thread":row
                }]),
            );
            let watch = request(&mut socket);
            assert_eq!(watch["tag"], "subscribeServerConfig");
            chunk(
                &mut socket,
                &watch["id"],
                json!([{"version":1,"type":"snapshot","config":config}]),
            );
            for enabled in [true, false] {
                chunk(
                    &mut socket,
                    &watch["id"],
                    json!([{
                        "version":1,"type":"settingsUpdated","payload":{"settings":{"threadGroupsEnabled":enabled}}
                    }]),
                );
            }
            if writable {
                let pin = request(&mut socket);
                assert_eq!(pin["payload"]["type"], "thread.pin");
                success(&mut socket, &pin["id"], json!({"sequence":102}));
            }
            assert_eq!(request(&mut socket)["_tag"], "Interrupt");
        }
    });
    for writable in [true, false] {
        let client = Client::new(Connection::connect(&host, TOKEN).expect("connect"));
        client.connected(writable);
        client.command(Command::Open("t".into()));
        assert!(matches!(client.next(), Event::Thread(_)));
        assert!(
            matches!(client.next(), Event::Shell(shell) if shell.threads[0].placement.group.is_none())
        );
        client.command(Command::WatchModels);
        assert!(matches!(client.next(), Event::Models(Ok(_))));
        assert!(
            matches!(client.next(), Event::Config(config) if config.threads.grouping == writable)
        );
        assert!(
            matches!(client.next(), Event::Shell(shell) if shell.threads[0].placement.group.as_ref().is_some_and(|group| group.id == "qa"))
        );
        assert!(matches!(client.next(), Event::Config(config) if !config.threads.grouping));
        let Event::Shell(hidden) = client.next() else {
            panic!("hidden group")
        };
        let thread = hidden.threads[0].clone();
        assert!(thread.placement.group.is_none());
        if writable {
            client.command(Command::Manage {
                thread: thread.clone(),
                change: ThreadChange::SetGroup(None),
            });
            assert!(matches!(client.next(), Event::Error(Error::Unsupported)));
            client.command(Command::Manage {
                thread,
                change: ThreadChange::Pin,
            });
            assert!(matches!(client.next(), Event::Accepted { .. }));
        }
        client.command(Command::Close);
    }
    peer.join().expect("server");
}

#[test]
fn organization_commands_preserve_the_offered_capabilities_and_reverse_actions() {
    use globe_core::thread_group::{GroupIcon, ThreadGroup};
    use t3_client::ThreadChange;
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut descriptor = environment();
        descriptor["capabilities"] = json!({"threadSettlement":true,"threadSnooze":true,"threadVisitedTracking":true,"threadGroups":true});
        server.http(
            "GET /.well-known/t3/environment",
            "200 OK",
            descriptor.clone(),
        );
        let (mut socket, shell) = Server::configure_with(
            server.session_with_features(
                json!({"authenticated":true,"permissions":["orchestration:read","orchestration:operate"]}),
                "topic-snooze-v1",
            ),
            json!({"environment":descriptor,"providers":[],"settings":{"threadGroupsEnabled":true}}),
        );
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let mut row = summary("t");
        row["activeRunId"] = Value::Null;
        row["status"] = json!("completed");
        row["latestRunId"] = json!("run-1");
        let group = json!({"id":"qa","name":"QA","icon":{"kind":"lucide","name":"flask-conical","color":"blue"}});
        for (seq, kind, expected, state) in [
            (
                101,
                "thread.settle",
                json!({"expectedLatestRunId":"run-1"}),
                json!({}),
            ),
            (
                102,
                "thread.unsettle",
                json!({"reason":"user"}),
                json!({"settledOverride":"settled"}),
            ),
            (
                103,
                "thread.snooze",
                json!({"snoozedUntil":"2032-03-04T12:00:00.000Z"}),
                json!({"settledOverride":"active"}),
            ),
            (
                104,
                "thread.unsnooze",
                json!({"reason":"user"}),
                json!({"snoozedUntil":"2032-03-04T12:00:00.000Z"}),
            ),
            (
                105,
                "thread.visit",
                json!({"visitedAt":"2026-12-27T13:30:01.500Z"}),
                json!({"snoozedUntil":null}),
            ),
            (
                106,
                "thread.group.set",
                json!({"group":group,"expectedGroup":null}),
                json!({"group":null}),
            ),
            (
                107,
                "thread.group.snooze",
                json!({"groupId":"qa","members":["t"],"snoozedUntil":"2032-03-04T12:00:00.000Z"}),
                json!({"group":group}),
            ),
            (
                108,
                "thread.group.snooze",
                json!({"groupId":"qa","members":["t"]}),
                json!({"snoozedUntil":"2032-03-04T12:00:00.000Z"}),
            ),
            (
                109,
                "thread.group.set",
                json!({"group":null,"expectedGroup":group}),
                json!({"snoozedUntil":null}),
            ),
        ] {
            row.as_object_mut()
                .expect("thread row")
                .extend(state.as_object().expect("thread fields").clone());
            chunk(
                &mut socket,
                &shell,
                json!([{
                    "kind":"thread.updated","sequence":seq,"location":"active","thread":row
                }]),
            );
            let cmd = request(&mut socket);
            let mut expected = expected;
            expected["type"] = json!(kind);
            expected["threadId"] = json!("t");
            expected["commandId"] = cmd["payload"]["commandId"].clone();
            assert_eq!(cmd["payload"], expected);
            success(&mut socket, &cmd["id"], json!({"sequence":seq+1}));
        }
    });
    let c = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    c.connected(true);
    c.command(Command::Open("t".into()));
    assert!(matches!(c.next(), Event::Thread(_)));
    let mut ungrouped = None;
    for change in [
        ThreadChange::Settle,
        ThreadChange::Unsettle,
        ThreadChange::Snooze("2032-03-04T12:00:00.000Z".into()),
        ThreadChange::Unsnooze,
        ThreadChange::Visit("2026-12-27T13:30:01.500Z".into()),
        ThreadChange::SetGroup(Some(ThreadGroup {
            id: "qa".into(),
            name: "QA".into(),
            icon: Some(GroupIcon::Lucide {
                name: "flask-conical".into(),
                color: "blue".into(),
            }),
        })),
        ThreadChange::SnoozeTopic {
            members: vec!["t".into()],
            until: Some("2032-03-04T12:00:00.000Z".into()),
        },
        ThreadChange::SnoozeTopic {
            members: vec!["t".into()],
            until: None,
        },
        ThreadChange::SetGroup(None),
    ] {
        let Event::Shell(view) = c.next() else {
            panic!("updated row")
        };
        if change == ThreadChange::Settle {
            c.command(Command::Manage {
                thread: view.threads[0].clone(),
                change: ThreadChange::Pin,
            });
            assert!(matches!(c.next(), Event::Error(Error::Unsupported)));
        }
        if let ThreadChange::SnoozeTopic { until, .. } = &change {
            c.command(Command::Manage {
                thread: view.threads[0].clone(),
                change: ThreadChange::SnoozeTopic {
                    members: vec!["t".into(), "other".into()],
                    until: until.clone(),
                },
            });
            assert!(matches!(c.next(), Event::Error(Error::StaleSelection)));
        }
        if let ThreadChange::SetGroup(group) = &change {
            if group.is_some() {
                ungrouped = Some(view.threads[0].clone());
            } else {
                c.command(Command::Manage {
                    thread: ungrouped.take().expect("original selection"),
                    change: ThreadChange::SetGroup(None),
                });
                assert!(matches!(c.next(), Event::Error(Error::StaleSelection)));
            }
        }
        c.command(Command::Manage {
            thread: view.threads[0].clone(),
            change,
        });
        assert!(matches!(c.next(), Event::Accepted { .. }));
    }
    peer.join().expect("server");
}

#[test]
fn read_only_review_uses_the_selected_threads_public_work_and_exact_checkpoint_range() {
    use t3_client::DiffRequest;
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        let item = json!({"id":"command","type":"command_execution","threadId":"t","status":"running","input":"cargo test"});
        snapshot["projection"]["turnItems"] = json!([
            item,
            {"id":"r","status":"completed","threadId":"t","type":"reasoning","text":"never displayed"},
            {"id":"x","type":"not-supported"}
        ]);
        snapshot["projection"]["checkpoints"] = json!([
            {"id":"base","threadId":"t","status":"ready","appRunOrdinal":null},
            {"id":"partial","threadId":"t","status":"ready","appRunOrdinal":1},
            {"id":"missing","threadId":"t","status":"stale","appRunOrdinal":1},
            {"id":"chat","threadId":"t","status":"ready","conversationOnly":true,"appRunOrdinal":2}
        ]);
        chunk(&mut socket, &open["id"], json!([snapshot]));
        let mut updated = item;
        updated["status"] = json!("completed");
        updated["exitCode"] = json!(0);
        updated["output"] = json!("passed");
        let ready = |key: &str| json!({"threadId":"t","status":"ready","id":key,"appRunOrdinal":3});
        chunk(
            &mut socket,
            &open["id"],
            json!([
                event(101, "turn-item.updated", updated),
                event(102, "checkpoint.captured", ready("one")),
                event(103, "checkpoint.captured", ready("two")),
            ]),
        );
        let read = request(&mut socket);
        assert_eq!(read["tag"], "orchestration.getTurnDiff");
        assert_eq!(
            read["payload"],
            json!({"fromTurnCount":2, "toTurnCount":3,"threadId":"t","ignoreWhitespace":true})
        );
        let body = json!({"threadId":"t","fromTurnCount":2,"toTurnCount":3,"diff":"+root","repositories":[{"name":"lib","diff":"+tracked"}]});
        success(&mut socket, &read["id"], body.clone());
        let all = request(&mut socket);
        assert_eq!(all["tag"], "orchestration.getFullThreadDiff");
        assert_eq!(
            all["payload"],
            json!({"threadId":"t","toTurnCount":3,"ignoreWhitespace":false})
        );
        success(
            &mut socket,
            &all["id"],
            json!({"threadId":"t","fromTurnCount":0,"toTurnCount":3,"diff":"+all"}),
        );
        let wrong = request(&mut socket);
        let mut wrong_body = body.clone();
        wrong_body["threadId"] = json!("elsewhere");
        success(&mut socket, &wrong["id"], wrong_body);
        let pending = request(&mut socket);
        let mut stale = ready("two");
        stale["status"] = json!("stale");
        chunk(
            &mut socket,
            &open["id"],
            json!([event(104, "checkpoint.captured", stale)]),
        );
        success(&mut socket, &pending["id"], body);
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    client.connected(false);
    client.command(Command::Open("t".into()));
    let Event::Thread(first) = client.next() else {
        panic!("snapshot")
    };
    assert_eq!(first.activity.len(), 1);
    assert_eq!(first.activity[0].label, "cargo test");
    assert!(first.reviewable_turns().is_empty());
    let Event::Thread(updated) = client.next() else {
        panic!("updates")
    };
    assert_eq!(updated.activity.len(), 1);
    assert_eq!(updated.activity[0].status, "completed");
    assert!(updated.activity[0].detail.ends_with("passed\nExit code 0"));
    assert_eq!(
        updated.reviewable_turns().into_iter().collect::<Vec<_>>(),
        [3]
    );
    let read = DiffRequest {
        request_id: uuid::Uuid::new_v4(),
        thread_id: "t".into(),
        from_turn_count: 2,
        to_turn_count: 3,
        ignore_whitespace: true,
    };
    for stale in [
        DiffRequest {
            request_id: uuid::Uuid::new_v4(),
            thread_id: "wrong".into(),
            ..read.clone()
        },
        DiffRequest {
            to_turn_count: 2,
            ..read.clone()
        },
    ] {
        client.command(Command::Diff(stale));
        assert!(matches!(
            client.next(),
            Event::Diff {
                result: Err(Error::StaleSelection),
                ..
            }
        ));
    }
    client.command(Command::Diff(read.clone()));
    let Event::Diff {
        request,
        result: Ok(body),
    } = client.next()
    else {
        panic!("diff")
    };
    assert_eq!(request, read);
    assert_eq!(body.diff, "+root");
    assert_eq!(body.repositories[0].diff, "+tracked");
    client.command(Command::Diff(DiffRequest {
        from_turn_count: 0,
        ignore_whitespace: false,
        ..read.clone()
    }));
    assert!(matches!(client.next(), Event::Diff{result:Ok(body),..} if body.diff=="+all"));
    client.command(Command::Diff(read.clone()));
    assert!(matches!(
        client.next(),
        Event::Diff {
            result: Err(Error::Protocol),
            ..
        }
    ));
    client.command(Command::Diff(read));
    assert!(matches!(client.next(), Event::Thread(view) if view.reviewable_turns().is_empty()));
    assert!(matches!(
        client.next(),
        Event::Diff {
            result: Err(Error::StaleSelection),
            ..
        }
    ));
    peer.join().expect("peer");
}

#[test]
fn file_reads_are_confined_to_the_open_threads_current_checkout() {
    use t3_client::{FileRequest, Files, Read};
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, shell) = server.connect(true);
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let search = request(&mut socket);
        assert_eq!(search["tag"], "projects.searchEntries");
        assert_eq!(
            search["payload"],
            json!({"cwd":"/fixture","query":"src","kind":"file","limit":200})
        );
        success(
            &mut socket,
            &search["id"],
            json!({"entries":[
            {"kind":"directory","path":"dir"},
            {"kind":"file","path":"src/lib.rs"},
            {"kind":"file","path":"../hidden"}
        ],"truncated":false}),
        );
        let read = request(&mut socket);
        assert_eq!(read["tag"], "projects.readFile");
        assert_eq!(
            read["payload"],
            json!({"cwd":"/fixture","relativePath":"src/lib.rs"})
        );
        let result = json!({"relativePath":"src/lib.rs","contents":"a\r\nb\n","byteLength":5,"truncated":false});
        success(&mut socket, &read["id"], result.clone());
        let read = request(&mut socket);
        let mut current = summary("t");
        current["worktreePath"] = json!("/separate");
        chunk(
            &mut socket,
            &shell,
            json!([{"kind":"thread.updated","thread":current,"location":"active","sequence":101}]),
        );
        success(&mut socket, &read["id"], result);
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    let Event::Config(config) = client.next() else {
        panic!("config")
    };
    assert!(config.can_read_files);
    let Event::Shell(shell) = client.next() else {
        panic!("shell")
    };
    let checkout = shell.checkout("t").expect("selected checkout");
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    let query = |operation| {
        Command::Files(FileRequest {
            checkout: checkout.clone(),
            operation,
        })
    };
    client.command(query(Read::Open("../file".into())));
    assert!(matches!(
        client.next(),
        Event::Files {
            result: Err(Error::InvalidCommand),
            ..
        }
    ));
    let mut stale = checkout.clone();
    stale.cwd = "/substitute".into();
    client.command(Command::Files(FileRequest {
        checkout: stale,
        operation: Read::Search("".into()),
    }));
    assert!(matches!(
        client.next(),
        Event::Files {
            result: Err(Error::StaleSelection),
            ..
        }
    ));
    client.command(query(Read::Search("src".into())));
    let Event::Files {
        result: Ok(list), ..
    } = client.next()
    else {
        panic!("file list")
    };
    assert!(matches!(&*list,Files::List{paths,..} if paths == &["src/lib.rs"]));
    client.command(query(Read::Open("src/lib.rs".into())));
    let Event::Files {
        result: Ok(text), ..
    } = client.next()
    else {
        panic!("file preview")
    };
    let Files::Text(preview) = &*text else {
        panic!("text")
    };
    assert_eq!(preview.line_count(), 2);
    assert_eq!(preview.line(0), Some("a"));
    assert_eq!(preview.line(1), Some("b"));
    client.command(query(Read::Open("src/lib.rs".into())));
    assert!(matches!(client.next(), Event::Shell(_)));
    assert!(matches!(
        client.next(),
        Event::Files {
            result: Err(Error::StaleSelection),
            ..
        }
    ));
    peer.join().expect("peer");
}

#[test]
fn terminal_input_is_bound_to_one_confirmed_process_and_reattach_cannot_create_a_new_shell() {
    for notification_first in [false, true] {
        terminal_lifetime(notification_first);
    }
}

fn terminal_lifetime(notification_first: bool) {
    use t3_client::terminal::{Change, Command as Pty, Target};
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let attach = request(&mut socket);
        assert_eq!(attach["tag"], "terminal.attach");
        let id = &attach["payload"]["terminalId"];
        assert!(id.as_str().expect("terminal id").starts_with("orbit-"));
        assert_eq!(attach["payload"]["cwd"], "/fixture");
        assert_eq!(attach["payload"]["threadId"], "t");
        let snapshot = json!({"type":"snapshot","snapshot":{
            "threadId":"t","terminalId":id,"status":"running","label":"Shell",
            "pid":851,"history":"hello","sequence":12,"worktreePath":null
        }});
        chunk(&mut socket, &attach["id"], json!([snapshot]));
        let write = request(&mut socket);
        assert_eq!(write["tag"], "terminal.write");
        assert_eq!(
            write["payload"],
            json!({"threadId":"t","terminalId":id,"expectedPid":851,"data":"pwd\r"})
        );
        success(&mut socket, &write["id"], Value::Null);
        let output =
            json!({"type":"output","threadId":"t","terminalId":id,"sequence":13,"data":"answer"});
        chunk(&mut socket, &attach["id"], json!([output, output]));
        assert_eq!(
            request(&mut socket),
            json!({"_tag":"Interrupt","requestId":attach["id"]})
        );
        let resume = request(&mut socket);
        assert_eq!(resume["tag"], "terminal.attach");
        assert_eq!(resume["payload"]["resume"], true);
        assert!(resume["payload"].get("cwd").is_none());
        assert_eq!(&resume["payload"]["terminalId"], id);
        chunk(&mut socket, &resume["id"], json!([snapshot]));
        let ended = json!({"type":"exited","threadId":"t","terminalId":id,
            "sequence":14,"exitCode":0,"exitSignal":15});
        chunk(&mut socket, &resume["id"], json!([ended]));
        let close = request(&mut socket);
        assert_eq!(close["tag"], "terminal.close");
        assert_eq!(close["payload"], json!({"threadId":"t","terminalId":id}));
        if notification_first {
            let closed = json!({"type":"closed","threadId":"t","terminalId":id,"sequence":14});
            chunk(&mut socket, &resume["id"], json!([closed]));
        }
        success(&mut socket, &close["id"], Value::Null);
        if !notification_first {
            assert_eq!(
                request(&mut socket),
                json!({"_tag":"Interrupt","requestId":resume["id"]})
            );
        }
        success(&mut socket, &resume["id"], Value::Null);
        let refresh = request(&mut socket);
        assert_eq!(refresh["tag"], "server.getConfig");
        success(
            &mut socket,
            &refresh["id"],
            json!({"environment":environment(),"providers":[]}),
        );
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("test client"));
    let Event::Config(config) = client.next() else {
        panic!("config")
    };
    assert!(config.can_use_terminal);
    let Event::Shell(shell) = client.next() else {
        panic!("shell")
    };
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    let target = Target::new(shell.checkout("t").expect("checkout"));
    let send = |cmd| client.command(Command::Terminal(cmd));
    let next = || {
        let Event::Terminal(event) = client.next() else {
            panic!("terminal")
        };
        assert_eq!(event.target, target);
        event.event
    };
    let write = |pid| Pty::Write {
        target: target.clone(),
        pid,
        data: "pwd\r".into(),
    };
    send(write(851));
    assert!(matches!(next(), Change::Failed(Error::StaleSelection)));
    let attach = |resume| Pty::Attach {
        target: target.clone(),
        resume,
        cols: 80,
        rows: 25,
    };
    send(attach(false));
    assert!(matches!(next(), Change::Snapshot { pid: Some(851), .. }));
    send(write(850));
    assert!(matches!(next(), Change::Failed(Error::StaleSelection)));
    send(write(851));
    assert!(matches!(next(),Change::Output(s) if s=="answer"));
    send(Pty::Detach(target.clone()));
    send(attach(true));
    assert!(matches!(next(), Change::Snapshot { .. }));
    let Change::Exited(exit) = next() else {
        panic!("missing terminal exit")
    };
    assert_eq!((exit.exit_code, exit.exit_signal), (Some(0), Some(15)));
    send(write(851));
    assert!(matches!(next(), Change::Failed(Error::StaleSelection)));
    send(Pty::Close(target.clone()));
    assert!(matches!(next(), Change::Closed));
    client.command(Command::RefreshModels);
    assert!(
        matches!(client.next(), Event::Models(Ok(_))),
        "the same shell must close only once"
    );
    peer.join().expect("terminal server");
}

#[test]
fn read_only_sessions_cannot_start_a_shell_or_browse_without_the_file_grant() {
    use t3_client::terminal::{Change, Command as Pty, Target};
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(false);
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        assert_eq!(
            request(&mut socket),
            json!({"_tag":"Interrupt","requestId":open["id"]})
        );
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
    let Event::Config(config) = client.next() else {
        panic!("config")
    };
    assert!(!config.can_use_terminal && !config.can_read_files);
    let Event::Shell(shell) = client.next() else {
        panic!("shell")
    };
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    let checkout = shell.checkout("t").expect("selected checkout");
    client.command(Command::Files(t3_client::FileRequest {
        checkout: checkout.clone(),
        operation: t3_client::Read::Search("".into()),
    }));
    assert!(matches!(
        client.next(),
        Event::Files {
            result: Err(Error::PermissionDenied),
            ..
        }
    ));
    client.command(Command::Terminal(Pty::Attach {
        target: Target::new(checkout),
        resume: false,
        cols: 80,
        rows: 24,
    }));
    assert!(
        matches!(client.next(),Event::Terminal(update) if matches!(update.event,Change::Failed(Error::PermissionDenied)))
    );
    client.command(Command::Close);
    peer.join().expect("peer");
}

fn picture() -> t3_client::UploadImage {
    use base64::prelude::{BASE64_STANDARD, Engine as _};
    let data = BASE64_STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=")
        .expect("base64 image fixture");
    t3_client::UploadImage::new("test.png", data).expect("valid PNG")
}

fn store_image(socket: &mut Socket, request: &Value, id: &str) {
    let image = &request["payload"]["attachments"][0];
    assert_eq!(image["name"], "test.png");
    assert!(
        image["dataUrl"]
            .as_str()
            .expect("data URL")
            .starts_with("data:image/png;base64,")
    );
    success(
        socket,
        &request["id"],
        json!({"attachments":[{
            "type":"image","name":"test.png","sizeBytes":image["sizeBytes"],"mimeType":"image/png","id":id
        }]}),
    );
}

#[test]
fn the_authenticated_config_can_withhold_image_uploads_from_an_operator() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let mut config = environment();
        config["capabilities"]["attachmentUploads"] = json!(false);
        let (mut socket, _) = Server::configure(server.socket(true), config);
        assert_eq!(request(&mut socket)["tag"], "orchestration.subscribeThread");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
    let Event::Config(config) = client.next() else {
        panic!("config")
    };
    assert!(config.can_operate && !config.can_upload_images);
    assert!(matches!(client.next(), Event::Shell(_)));
    client.command(Command::Launch {
        project_id: "p".into(),
        title: "Picture".into(),
        model_selection: ModelSelection::new("devReplay", "approval"),
        workspace: t3_client::Workspace::Root,
        text: String::new(),
        plan: false,
        images: vec![picture()],
    });
    assert!(matches!(
        client.next(),
        Event::Error(Error::PermissionDenied)
    ));
    client.command(Command::Open("t".into()));
    peer.join().expect("test peer");
}

#[test]
fn an_image_only_server_never_receives_a_document_payload() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        assert_eq!(request(&mut socket)["tag"], "orchestration.subscribeThread");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).unwrap());
    let Event::Config(config) = client.next() else {
        panic!("config")
    };
    assert!(config.can_upload_images && !config.can_upload_files);
    assert!(matches!(client.next(), Event::Shell(_)));
    client.command(Command::Launch {
        project_id: "p".into(),
        title: "Review".into(),
        model_selection: ModelSelection::new("orbitAcp-shared", "default"),
        workspace: t3_client::Workspace::Root,
        text: "read".into(),
        plan: false,
        images: vec![picture()],
    });
    assert!(matches!(client.next(), Event::Error(Error::Unsupported)));
    client.command(Command::Launch {
        project_id: "p".into(),
        title: "Review".into(),
        model_selection: ModelSelection::new("devReplay", "approval"),
        workspace: t3_client::Workspace::Root,
        text: "read".into(),
        plan: false,
        images: vec![t3_client::UploadImage::file("costs.csv", b"1,2".to_vec()).unwrap()],
    });
    assert!(matches!(
        client.next(),
        Event::Error(Error::PermissionDenied)
    ));
    client.command(Command::Open("t".into()));
    peer.join().unwrap();
}

#[test]
fn image_persistence_and_launch_share_the_same_thread_and_message() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let upload = request(&mut socket);
        assert_eq!(upload["tag"], "assets.persistChatAttachments");
        store_image(&mut socket, &upload, "img-42");
        let launch = request(&mut socket);
        assert_eq!(launch["tag"], "orchestration.launchThread");
        let payload = &launch["payload"];
        assert_eq!(payload["threadId"], upload["payload"]["threadId"]);
        assert_eq!(
            payload["initialMessage"]["messageId"],
            upload["payload"]["messageId"]
        );
        assert_eq!(payload["interactionMode"], "plan");
        assert_eq!(payload["initialMessage"]["attachments"][0]["id"], "img-42");
        assert!(!payload.to_string().contains("dataUrl"));
        success(
            &mut socket,
            &launch["id"],
            json!({"threadId":payload["threadId"],"resumed":false}),
        );
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
    client.connected(true);
    client.command(Command::Launch {
        project_id: "p".into(),
        title: "Check".into(),
        model_selection: ModelSelection::new("devReplay", "approval"),
        workspace: t3_client::Workspace::Root,
        text: String::new(),
        plan: true,
        images: vec![picture()],
    });
    assert!(matches!(client.next(),Event::Launched(id) if !id.is_empty()));
    peer.join().expect("test peer");
}

#[test]
fn queued_changes_bind_the_observed_prompt_to_each_command() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        let queued = json!({"id":"queued","threadId":"t","userMessageId":"later","status":"queued","queuePosition":1});
        snapshot["projection"]["runs"] = json!([queued]);
        let message = json!({"id":"later","threadId":"t","runId":"queued","role":"user","text":"After","streaming":false});
        snapshot["projection"]["messages"]
            .as_array_mut()
            .unwrap()
            .push(message.clone());
        chunk(&mut socket, &open["id"], json!([snapshot]));
        let edit = request(&mut socket);
        assert_eq!(edit["tag"], "orchestration.dispatchCommand");
        let payload = &edit["payload"];
        assert_eq!(payload["type"], "queued-run.edit");
        assert_eq!(payload["runId"], "queued");
        assert_eq!(payload["text"], "Updated");
        assert!(payload.get("attachments").is_none());
        success(&mut socket, &edit["id"], json!({"sequence":101}));
        let mut changed = message;
        changed["text"] = json!("Updated");
        chunk(
            &mut socket,
            &open["id"],
            json!([event(102, "message.updated", changed.clone())]),
        );
        let cancel = request(&mut socket);
        assert_eq!(cancel["payload"]["type"], "queued-run.cancel");
        assert_eq!(cancel["payload"]["runId"], "queued");
        success(&mut socket, &cancel["id"], json!({"sequence":103}));
        let mut done = queued;
        done["status"] = json!("cancelled");
        done["queuePosition"] = Value::Null;
        done["startedAt"] = Value::Null;
        chunk(
            &mut socket,
            &open["id"],
            json!([event(104, "run.updated", done.clone())]),
        );
        let mut replay = thread_snapshot();
        replay["snapshotSequence"] = json!(105);
        replay["projection"]["runs"] = json!([done]);
        replay["projection"]["messages"]
            .as_array_mut()
            .unwrap()
            .push(changed);
        chunk(&mut socket, &open["id"], json!([replay]));
        replay["snapshotSequence"] = json!(106);
        replay["projection"]["messages"][1]["runId"] = json!("run-1");
        chunk(&mut socket, &open["id"], json!([replay]));
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).unwrap());
    client.connected(true);
    client.command(Command::Open("t".into()));
    let Event::Thread(detail) = client.next() else {
        panic!("expected thread")
    };
    assert_eq!(detail.messages.len(), 1);
    assert_eq!(detail.queue[0].message.text, "After");
    let active = std::sync::Arc::new(
        serde_json::from_value::<t3_client::ThreadSummary>(summary("t")).unwrap(),
    );
    let change = |observed, change| Command::Queue {
        thread: active.clone(),
        observed,
        change,
    };
    client.command(change(
        detail.queue.clone(),
        t3_client::QueueChange::Edit {
            run: "queued".into(),
            text: "Updated".into(),
        },
    ));
    assert!(matches!(client.next(), Event::Accepted { .. }));
    let Event::Thread(updated) = client.next() else {
        panic!("expected edit")
    };
    assert_eq!(updated.queue[0].message.text, "Updated");
    let cancel = || t3_client::QueueChange::Cancel("queued".into());
    client.command(change(detail.queue, cancel()));
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(change(updated.queue, cancel()));
    assert!(matches!(client.next(), Event::Accepted { .. }));
    let Event::Thread(cancelled) = client.next() else {
        panic!("expected cancellation")
    };
    assert!(cancelled.queue.is_empty());
    assert_eq!(cancelled.messages.len(), 1);
    let Event::Thread(replayed) = client.next() else {
        panic!("expected fresh snapshot")
    };
    assert!(replayed.queue.is_empty());
    assert_eq!(
        replayed.messages.len(),
        1,
        "a cancelled prompt must stay out of the transcript after reconnect"
    );
    let Event::Thread(promoted) = client.next() else {
        panic!("expected promoted prompt")
    };
    assert!(promoted.queue.is_empty());
    assert_eq!(
        promoted.messages[1].text, "Updated",
        "promoting a prompt reuses its message ID"
    );
    client.command(Command::Close);
    peer.join().expect("test peer");
}

#[test]
fn shared_acp_restart_needs_explicit_support_on_the_current_session() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let socket = server.socket(true);
        let (mut socket, shell) = Server::configure_with(
            socket,
            json!({
                "environment":environment(),
                "providers":[{"instanceId":"orbitAcp-a","driver":"acpRegistry","enabled":true,
                    "installed":true,"status":"ready","models":[{"slug":"large","name":"Large"}]}]
            }),
        );
        let mut row = summary("t");
        row["modelSelection"] = json!({"instanceId":"orbitAcp-a","model":"large"});
        row["interactionMode"] = json!("default");
        row["activeProviderThreadId"] = json!("provider-t");
        chunk(
            &mut socket,
            &shell,
            json!([{"kind":"thread.updated","location":"active","sequence":101,"thread":row}]),
        );
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        let mut session = json!({"id":"s","providerInstanceId":"orbitAcp-a","status":"running","model":"large",
            "capabilities":{"turns":{"supportsQueuedMessages":true,"supportsInterrupt":true,"supportsSteeringByInterruptRestart":false}}});
        snapshot["projection"]["providerSessions"] = json!([session]);
        snapshot["projection"]["providerThreads"] =
            json!([{"id":"provider-t","providerSessionId":"s"}]);
        chunk(&mut socket, &open["id"], json!([snapshot]));
        let next = request(&mut socket);
        assert_eq!(
            next["payload"]["dispatchMode"],
            json!({"type":"queue_after_active"})
        );
        assert_eq!(next["payload"]["modelSelection"], row["modelSelection"]);
        assert_eq!(next["payload"]["text"], "Next");
        assert_eq!(next["payload"]["attachments"], json!([]));
        success(&mut socket, &next["id"], json!({"sequence":102}));
        session["capabilities"]["turns"]["supportsSteeringByInterruptRestart"] = json!(true);
        chunk(
            &mut socket,
            &open["id"],
            json!([event(103, "provider-session.updated", session.clone())]),
        );
        let restart = request(&mut socket);
        assert_eq!(restart["payload"]["modelSelection"], row["modelSelection"]);
        assert_eq!(restart["payload"]["deliveryIntent"], "restart");
        assert_eq!(
            restart["payload"]["dispatchMode"],
            json!({"type":"restart_active","targetRunId":"run-1"})
        );
        success(&mut socket, &restart["id"], json!({"sequence":104}));
        session["capabilities"]["turns"]["supportsQueuedMessages"] = json!(false);
        chunk(
            &mut socket,
            &open["id"],
            json!([event(105, "provider-session.updated", session)]),
        );
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).unwrap());
    client.connected(true);
    let Event::Shell(shell) = client.next() else {
        panic!("missing shared agent")
    };
    let active = &shell.threads[0];
    client.command(Command::Open("t".into()));
    let Event::Thread(detail) = client.next() else {
        panic!("missing thread")
    };
    assert!(
        detail
            .steering_target(active, t3_client::Steering::InterruptAndRestart, false)
            .is_none()
    );
    assert!(!detail.can_queue_host_agent(active, &[]));
    let send = |model_selection| Command::Send {
        thread: active.clone(),
        text: "Next".into(),
        images: vec![],
        model_selection,
        steer: None,
    };
    client.command(send(Some(ModelSelection::new("orbitAcp-a", "small"))));
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(Command::Send {
        thread: active.clone(),
        model_selection: None,
        text: "Image".into(),
        images: vec![picture()],
        steer: None,
    });
    assert!(matches!(client.next(), Event::Error(Error::Unsupported)));
    client.command(send(None));
    assert!(matches!(client.next(), Event::Accepted { .. }));
    let Event::Thread(detail) = client.next() else {
        panic!("missing updated ACP capabilities")
    };
    let target = |summary: &t3_client::ThreadSummary| {
        detail.steering_target(summary, t3_client::Steering::InterruptAndRestart, false)
    };
    let mut stale = active.as_ref().clone();
    stale.active_provider_thread_id = None;
    assert!(target(&stale).is_none());
    stale = active.as_ref().clone();
    stale.model_selection.model = "small".into();
    assert!(target(&stale).is_none());
    stale = active.as_ref().clone();
    stale.runtime_mode = "full-access".into();
    assert!(target(&stale).is_none());
    let restart = || Command::Send {
        thread: active.clone(),
        text: "Replace".into(),
        model_selection: None,
        images: vec![],
        steer: Some(target(active).unwrap()),
    };
    client.command(restart());
    assert!(matches!(client.next(), Event::Accepted { .. }));
    assert!(matches!(client.next(), Event::Thread(_)));
    client.command(restart());
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(send(None));
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(Command::Close);
    peer.join().unwrap();
}

#[test]
fn claude_can_restart_by_interrupting_and_queueing() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, shell) = server.connect(true);
        let mut row = summary("t");
        row["modelSelection"] = json!({"instanceId":"claudeAgent","model":"default"});
        chunk(
            &mut socket,
            &shell,
            json!([{"kind":"thread.updated","location":"active","sequence":101,"thread":row}]),
        );
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        let session = &mut snapshot["projection"]["providerSessions"][0];
        session["providerInstanceId"] = json!("claudeAgent");
        session["capabilities"]["turns"] = json!({
            "supportsActiveSteering":true, "supportsInterrupt":true,
            "supportsQueuedMessages":true, "supportsSteeringByInterruptRestart":false
        });
        chunk(&mut socket, &open["id"], json!([snapshot]));
        let restart = request(&mut socket);
        assert_eq!(
            restart["payload"]["dispatchMode"],
            json!({"type":"restart_active","targetRunId":"run-1"})
        );
        success(&mut socket, &restart["id"], json!({"sequence":102}));
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).unwrap());
    client.connected(true);
    let Event::Shell(shell) = client.next() else {
        panic!("expected Claude thread")
    };
    client.command(Command::Open("t".into()));
    let Event::Thread(detail) = client.next() else {
        panic!("expected active thread")
    };
    let active = &shell.threads[0];
    let target = detail
        .steering_target(active, t3_client::Steering::InterruptAndRestart, false)
        .unwrap();
    client.command(Command::Send {
        thread: active.clone(),
        text: "Change course".into(),
        model_selection: None,
        images: vec![],
        steer: Some(target),
    });
    assert!(matches!(client.next(), Event::Accepted { .. }));
    client.command(Command::Close);
    peer.join().unwrap();
}

#[test]
fn a_restart_keeps_the_selected_delivery_mode_across_an_upload() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let open = request(&mut socket);
        let mut snapshot = thread_snapshot();
        snapshot["projection"]["providerSessions"][0]["capabilities"]["turns"] = json!({
            "supportsInterrupt":true, "supportsSteeringByInterruptRestart":true
        });
        chunk(&mut socket, &open["id"], json!([snapshot]));
        let restart = request(&mut socket);
        assert_eq!(restart["tag"], "orchestration.dispatchCommand");
        assert_eq!(
            restart["payload"]["dispatchMode"],
            json!({"type":"restart_active","targetRunId":"run-1"})
        );
        assert_eq!(restart["payload"]["deliveryIntent"], "restart");
        success(&mut socket, &restart["id"], json!({"sequence":101}));
        let upload = request(&mut socket);
        assert_eq!(upload["tag"], "assets.persistChatAttachments");
        chunk(
            &mut socket,
            &open["id"],
            json!([event(
                102,
                "provider-session.updated",
                thread_snapshot()["projection"]["providerSessions"][0].take()
            )]),
        );
        store_image(&mut socket, &upload, "img-42");
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).unwrap());
    client.connected(true);
    client.command(Command::Open("t".into()));
    let Event::Thread(detail) = client.next() else {
        panic!("expected active thread")
    };
    let active = std::sync::Arc::new(serde_json::from_value(summary("t")).unwrap());
    let target = detail
        .steering_target(&active, t3_client::Steering::InterruptAndRestart, false)
        .unwrap();
    let restart = |images| Command::Send {
        thread: active.clone(),
        text: "Change course".into(),
        model_selection: None,
        images,
        steer: Some(target.clone()),
    };
    client.command(restart(vec![]));
    assert!(matches!(client.next(), Event::Accepted { .. }));
    client.command(restart(vec![picture()]));
    assert!(matches!(client.next(), Event::Thread(_)));
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(Command::Close);
    peer.join().expect("test peer");
}

#[test]
fn never_dispatch_an_upload_after_permissions_or_the_active_run_change() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, shell) = server.connect(true);
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let steer = request(&mut socket);
        assert_eq!(steer["tag"], "orchestration.dispatchCommand");
        assert_eq!(
            steer["payload"]["dispatchMode"],
            json!({"type":"steer_active","targetRunId":"run-1"})
        );
        success(&mut socket, &steer["id"], json!({"sequence":101}));
        let upload = request(&mut socket);
        store_image(&mut socket, &upload, "../bad");
        let second = request(&mut socket);
        assert_eq!(second["tag"], "assets.persistChatAttachments");
        let mut row = summary("t");
        row["runtimeMode"] = json!("full-access");
        chunk(
            &mut socket,
            &shell,
            json!([{"kind":"thread.updated","location":"active","sequence":105,"thread":row}]),
        );
        store_image(&mut socket, &second, "img-42");
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
    client.connected(true);
    client.command(Command::Open("t".into()));
    let Event::Thread(detail) = client.next() else {
        panic!("expected active thread")
    };
    let active = std::sync::Arc::new(serde_json::from_value(summary("t")).expect("thread summary"));
    let live = detail
        .steering_target(&active, t3_client::Steering::Live, false)
        .unwrap();
    let follow = |run: Option<&str>, images| Command::Send {
        thread: active.clone(),
        text: "Follow".into(),
        model_selection: None,
        images,
        steer: run.map(|id| {
            let mut target = live.clone();
            target.run_id = id.into();
            target
        }),
    };
    client.command(follow(Some("other"), vec![]));
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(follow(Some("run-1"), vec![]));
    assert!(matches!(client.next(), Event::Accepted { .. }));
    client.command(follow(None, vec![picture()]));
    assert!(matches!(client.next(), Event::Error(Error::Protocol)));
    client.command(follow(None, vec![picture()]));
    assert!(matches!(client.next(), Event::Shell(_)));
    assert!(matches!(client.next(), Event::Error(Error::StaleSelection)));
    client.command(Command::Close);
    peer.join().expect("test peer");
}

#[test]
fn refreshing_the_model_catalog_keeps_the_current_conversation_live() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let config = request(&mut socket);
        assert_eq!(config["tag"], "server.getConfig");
        success(
            &mut socket,
            &config["id"],
            json!({
                "environment":environment(),"providers":[{
                    "instanceId":"late","driver":"codex","status":"ready","installed":true,
                    "enabled":true,"models":[{"slug":"first","name":"First"}]
                }]
            }),
        );
        chunk(
            &mut socket,
            &open["id"],
            json!([message(104, "After refresh")]),
        );
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    client.connected(true);
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    client.command(Command::RefreshModels);
    assert!(
        matches!(client.next(),Event::Models(Ok(models)) if models.len()==1 && models[0].instance_id=="late")
    );
    assert!(matches!(client.next(),Event::Thread(t) if t.messages[0].text=="After refresh"));
    peer.join().expect("peer");
}

#[test]
fn config_updates_track_rust_host_provider_changes_and_recheck_environment() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let (mut socket, _) = server.connect(true);
        let config = request(&mut socket);
        assert_eq!(config["tag"], "subscribeServerConfig");
        assert_eq!(
            config["payload"],
            json!({"omitKeybindings":true,"workspaceSnapshotsOnDemand":true})
        );
        let snapshot = json!({"version":1,"type":"snapshot","config":{"environment":environment(),"providers":[]}});
        chunk(&mut socket, &config["id"], json!([snapshot]));
        let providers = json!([{"instanceId":"native","driver":"codex","status":"ready","installed":true,
            "enabled":true,"models":[{"slug":"default","name":"Fixture model"}]}]);
        chunk(
            &mut socket,
            &config["id"],
            json!([
                {"version":1,"type":"settingsUpdated","payload":{}},
                {"version":1,"type":"providerStatuses","payload":{"providers":providers}}
            ]),
        );
        let open = request(&mut socket);
        assert_eq!(open["tag"], "orchestration.subscribeThread");
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let mut changed = snapshot;
        changed["config"]["environment"]["environmentId"] = json!("other-host");
        send(
            &mut socket,
            json!({"_tag":"Chunk","requestId":config["id"],"values":[changed]}),
        );
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("start"));
    client.connected(true);
    client.command(Command::WatchModels);
    assert!(matches!(client.next(),Event::Models(Ok(models)) if models.is_empty()));
    assert!(matches!(client.next(),Event::Models(Ok(models)) if models[0].instance_id=="native"));
    client.command(Command::WatchModels);
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    assert!(matches!(
        client.next(),
        Event::Disconnected(Error::EnvironmentChanged)
    ));
    peer.join().expect("test peer");
}

#[test]
fn connected_issues_reject_foreign_or_unbounded_results_without_closing_the_session() {
    use globe_core::git::issues::browse::{Query, Request as IssueRequest};
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        server.descriptor();
        let socket = server.session_with_features(
            json!({
                "authenticated":true, "permissions":["orchestration:read"]
            }),
            "project-issues-v1",
        );
        let (mut socket, _) = Server::configure(socket, environment());
        for (project, page, count) in [("other", 1, 0), ("p", 2, 0), ("p", 1, 26), ("p", 1, 0)] {
            let read = request(&mut socket);
            assert_eq!(read["tag"], "orbit.issues.browse");
            assert_eq!(
                read["payload"],
                json!({
                    "projectId":"p", "page":1, "request":{"kind":"list","query":"draft","state":null}
                })
            );
            let row = json!({"number":7,"title":"Lost draft","state":"open","author":null,"commentCount":1});
            success(
                &mut socket,
                &read["id"],
                json!({
                    "projectId":project,"page":page,"more":false,"items":{"list":vec![row;count]}
                }),
            );
        }
        let read = request(&mut socket);
        assert_eq!(
            read["payload"]["request"],
            json!({"kind":"read", "number":7})
        );
        success(
            &mut socket,
            &read["id"],
            json!({
                "projectId":"p","page":1,"more":false,
                "items":{"read":{
                    "issue":{"number":8,"title":"A different issue","state":"open","author":null,"commentCount":0},
                    "body":"","comments":[],"commentsUnavailable":false
                }}
            }),
        );
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connection"));
    client.connected(false);
    for valid in [false, false, false, true] {
        let request_id = uuid::Uuid::new_v4();
        client.command(Command::Issues {
            request_id,
            query: Query {
                project_id: "p".into(),
                page: 1,
                request: IssueRequest::List {
                    state: None,
                    query: "draft".into(),
                },
            },
        });
        let Event::Issues {
            request_id: id,
            result,
        } = client.next()
        else {
            panic!("expected issue response")
        };
        assert_eq!(id, request_id);
        assert_eq!(result.err(), (!valid).then_some(Error::Protocol));
    }
    let request_id = uuid::Uuid::new_v4();
    client.command(Command::Issues {
        request_id,
        query: Query {
            project_id: "p".into(),
            page: 1,
            request: IssueRequest::Read { number: 7 },
        },
    });
    assert!(matches!(client.next(), Event::Issues {
        request_id: id, result: Err(Error::Protocol)
    } if id == request_id));
    drop(client);
    peer.join().expect("server");
}
