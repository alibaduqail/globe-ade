//! A suggestion guest reaches the owner's review through the real listener.
//! Only the owner's send reaches the agent.
#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

use async_tungstenite::tungstenite::{Message, WebSocket, client, client::IntoClientRequest};
use globe_engine::{
    archive::Worker,
    engine::{Engine, Space},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use t3_client::{Command, Connection, Event, ModelSelection, Workspace};
use t3_host::{Access, CredentialKind, Decision, Listener, Options, SuggestionState, token_digest};

const WAIT: Duration = Duration::from_secs(15);
const FORM: &str = "Content-Type: application/x-www-form-urlencoded\r\n";

fn secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

struct Fixture {
    engine: Engine,
    space: Space,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let folder = root.join("project");
        fs::create_dir(&folder).unwrap();
        let space = Space {
            root: folder,
            name: "project".into(),
            symbol: "O".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: Some(false),
        };
        let engine = Engine::new(Some(Worker::start(root.join("profile"))));
        let program = root.join("local-provider");
        globe_testing::script(&program, include_str!("fixtures/provider.sh"));
        engine.use_program(program);
        engine.set_spaces(vec![space.clone()]);
        engine.load(&space.root, space.model.clone()).unwrap();
        Self {
            engine,
            space,
            _dir: dir,
        }
    }

    fn listen(&self, access: Access, token: &str) -> Listener {
        Listener::start(
            self.engine.clone(),
            Options {
                project_id: self.space.id(),
                access,
                token_digest: token_digest(token).unwrap(),
            },
        )
        .unwrap()
    }

    // The owner starts a supervised thread through an operating listener.
    fn launch(&self) -> String {
        let token = secret();
        let server = self.listen(
            Access {
                operate: true,
                ..Access::default()
            },
            &token,
        );
        let endpoint = format!("http://127.0.0.1:{}", server.port());
        let connection = Connection::connect(&endpoint, &token).unwrap();
        let events = connection.events().clone();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(event) = events.recv_blocking() {
                if send.send(event).is_err() {
                    break;
                }
            }
        });
        connection
            .send(Command::Launch {
                images: Vec::new(),
                plan: false,
                project_id: self.space.id(),
                title: "Suggestions".into(),
                workspace: Workspace::Root,
                model_selection: ModelSelection::new("claudeAgent", "default"),
                text: "First".into(),
            })
            .unwrap();
        let mut launched = None;
        let end = Instant::now() + WAIT;
        while Instant::now() < end {
            match receive.recv_timeout(WAIT).unwrap() {
                Event::Launched(id) => launched = Some(id),
                Event::Shell(shell)
                    if launched.as_ref().is_some_and(|id| {
                        shell
                            .threads
                            .iter()
                            .any(|t| &t.id == id && t.status == "completed")
                    }) =>
                {
                    return launched.unwrap();
                }
                Event::Error(error) | Event::Disconnected(error) => panic!("launch: {error}"),
                _ => {}
            }
        }
        panic!("the thread did not finish its first turn")
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.space.root.join(name)).unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

fn http(listener: &Listener, target: &str, headers: &str, body: &str) -> (u16, String, Value) {
    let port = listener.port();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        stream,
        "{target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    let mut json = String::new();
    reader.read_to_string(&mut json).unwrap();
    let body = serde_json::from_str(&json).unwrap_or(Value::Null);
    (status, head, body)
}

fn redeem(listener: &Listener, code: &str) -> (String, String, String) {
    let form = format!(
        "grant_type=urn:ietf:params:oauth:grant-type:token-exchange&subject_token_type=urn:t3:params:oauth:token-type:environment-bootstrap&requested_token_type=urn:ietf:params:oauth:token-type:access_token&subject_token={code}"
    );
    let (status, _, grant) = http(listener, "POST /oauth/token", FORM, &form);
    assert_eq!(status, 200);
    assert_eq!(grant["scope"], "orchestration:read");
    assert_eq!(grant["expires_in"], 900);
    let bearer = grant["access_token"].as_str().unwrap().to_owned();
    let auth = format!("Authorization: Bearer {bearer}\r\n");
    let (status, head, session) = http(listener, "GET /api/auth/session", &auth, "");
    assert_eq!(status, 200);
    assert_eq!(session["permissions"], json!(["orchestration:read"]));
    let features = head
        .lines()
        .find_map(|line| line.strip_prefix("X-Orbit-Features: "))
        .unwrap_or_default()
        .to_owned();
    let id = session["sessionId"].as_str().unwrap().to_owned();
    (bearer, features, id)
}

struct Guest {
    ws: WebSocket<TcpStream>,
    chunks: Vec<Value>,
}

impl Guest {
    fn connect(listener: &Listener, bearer: &str) -> Self {
        let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, listener.port())).unwrap();
        tcp.set_read_timeout(Some(WAIT)).unwrap();
        let mut request = format!(
            "ws://127.0.0.1:{}/ws?orchestrationProtocol=2",
            listener.port()
        )
        .into_client_request()
        .unwrap();
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {bearer}").parse().unwrap());
        let (ws, _) = client(request, tcp).unwrap();
        Self {
            ws,
            chunks: Vec::new(),
        }
    }

    fn request(&mut self, id: &str, tag: &str, payload: Value) {
        let frame = json!({"_tag":"Request","id":id,"tag":tag,"payload":payload});
        self.ws.send(Message::text(frame.to_string())).unwrap();
    }

    fn read(&mut self) -> Option<Value> {
        use async_tungstenite::tungstenite::Error;
        loop {
            match self.ws.read() {
                Ok(message) if message.is_text() => {
                    return Some(serde_json::from_slice(&message.into_data()).unwrap());
                }
                Ok(_) => {}
                Err(Error::Io(error))
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    panic!("the listener sent nothing")
                }
                Err(_) => return None,
            }
        }
    }

    // Acknowledge and keep stream chunks. Return any other frame.
    fn pump(&mut self) -> Option<Value> {
        let frame = self.read().expect("the socket closed");
        if frame["_tag"] != "Chunk" {
            return Some(frame);
        }
        let stream = frame["requestId"].clone();
        let ack = json!({"_tag":"Ack","requestId":stream});
        self.ws.send(Message::text(ack.to_string())).unwrap();
        self.chunks
            .extend(frame["values"].as_array().unwrap().iter().cloned());
        None
    }

    fn call(&mut self, id: &str, tag: &str, payload: Value) -> Value {
        self.request(id, tag, payload);
        loop {
            if let Some(frame) = self.pump()
                && frame["requestId"] == id
            {
                return frame["exit"].clone();
            }
        }
    }

    fn snapshot(&mut self, ready: impl Fn(&Value) -> bool) -> Value {
        loop {
            if let Some(found) = self.chunks.iter().rev().find(|value| ready(value)) {
                return found.clone();
            }
            self.pump();
        }
    }
}

fn failure(exit: &Value) -> &Value {
    &exit["cause"][0]["error"]
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        if ready() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn only_the_owner_sends_a_suggestion_and_the_guest_sees_the_receipt() {
    let f = Fixture::new();
    let thread = f.launch();
    wait_until("the first reply", || f.file("deliveries") == "1\n");
    let token = secret();
    // A read-only share: the guest never gains operate, and the owner needs none.
    let server = f.listen(Access::default(), &token);
    assert_eq!(
        server
            .issue_suggestion_code("not-a-thread")
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        server
            .issue_suggestion_code(&uuid::Uuid::new_v4().to_string())
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    let plain = server.issue_guest_code().unwrap();
    let (reader, features, _) = redeem(&server, &plain);
    assert_eq!(features, "guest-v1");
    let mut reader = Guest::connect(&server, &reader);
    let denied = reader.call("w", "orbit.guest.proposals", json!({}));
    assert_eq!(failure(&denied)["_tag"], "OrbitGuestProposalError");
    assert_eq!(failure(&denied)["reason"], "denied");

    let code = server.issue_suggestion_code(&thread).unwrap();
    let (bearer, features, guest_id) = redeem(&server, &code);
    assert_eq!(features, "guest-v1, guest-proposals-v1");
    let mut guest = Guest::connect(&server, &bearer);
    guest.request("sync", "orbit.guest.proposals", json!({}));
    let first = guest.snapshot(|value| value["threadId"] == thread.as_str());
    assert_eq!(first["expiresAt"].as_str().unwrap().len(), 24);
    assert_eq!(first["active"], true);
    assert_eq!(first["proposals"], json!([]));

    let elsewhere = guest.call(
        "p0",
        "orbit.guest.propose",
        json!({"threadId":uuid::Uuid::new_v4().to_string(),"proposalId":"c-0","text":"Hi"}),
    );
    assert_eq!(failure(&elsewhere)["reason"], "denied");
    let dispatch = guest.call(
        "d",
        "orchestration.dispatchCommand",
        json!({"type":"message.dispatch","commandId":"c","threadId":thread,"messageId":"m",
            "text":"Direct","attachments":[],"createdBy":"user","creationSource":"web",
            "dispatchMode":{"type":"start_immediately"}}),
    );
    assert_eq!(failure(&dispatch)["requiredScope"], "orchestration:operate");

    let text = "Suggested follow-up from a guest";
    let payload = json!({"threadId":thread,"proposalId":"c-1","text":text});
    let receipt = guest.call("p1", "orbit.guest.propose", payload.clone());
    assert_eq!(receipt["value"]["proposal"]["state"], "pending");
    assert_eq!(
        guest.call("p1-again", "orbit.guest.propose", payload)["value"],
        receipt["value"]
    );
    let changed = json!({"threadId":thread,"proposalId":"c-1","text":"Other"});
    assert_eq!(
        failure(&guest.call("p1-changed", "orbit.guest.propose", changed))["reason"],
        "stale"
    );
    assert!(!f.file("received").contains(text));

    let listed = server.suggestions();
    assert_eq!(listed.len(), 1);
    let shown = &listed[0];
    assert_eq!(shown.thread_id, thread);
    assert_eq!(shown.text, text);
    assert_eq!(shown.state, SuggestionState::Pending);
    assert!(!serde_json::to_string(&listed).unwrap().contains(&bearer));
    let wrong = "0".repeat(64);
    assert_eq!(
        server
            .review(&shown.id, &wrong, Decision::Send)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        server
            .review(&shown.id, &shown.digest, Decision::Send)
            .unwrap(),
        SuggestionState::Sending
    );
    assert_eq!(
        server
            .review(&shown.id, &shown.digest, Decision::Send)
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    wait_until("the owner's send", || {
        server.suggestions()[0].state == SuggestionState::Sent
    });
    wait_until("the second reply", || f.file("deliveries") == "1\n2\n");
    assert!(f.file("received").contains(text));
    let sent = guest.snapshot(|value| value["proposals"][0]["state"] == "sent");
    assert_eq!(sent["proposals"][0]["proposalId"], "c-1");
    assert!(!sent.to_string().contains(&shown.id));

    guest.call(
        "p2",
        "orbit.guest.propose",
        json!({"threadId":thread,"proposalId":"c-2","text":"Left pending"}),
    );
    let pending = server
        .suggestions()
        .into_iter()
        .find(|s| s.state == SuggestionState::Pending)
        .unwrap();
    assert!(
        server
            .credentials(CredentialKind::Session)
            .unwrap()
            .iter()
            .any(|c| c.id == guest_id && c.guest)
    );
    assert!(server.revoke(CredentialKind::Session, &guest_id).unwrap());
    let revoked = server
        .suggestions()
        .into_iter()
        .find(|s| s.id == pending.id)
        .unwrap();
    assert_eq!(revoked.state, SuggestionState::Revoked);
    assert_eq!(
        server
            .review(&pending.id, &pending.digest, Decision::Send)
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    wait_until("the guest socket to close", || guest.read().is_none());
    assert_eq!(f.file("deliveries"), "1\n2\n");
}
