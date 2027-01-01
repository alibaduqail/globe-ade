//! Exercise the native host with the same connection the GPUI app uses.
#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

use globe_engine::{
    archive::Worker,
    engine::{Engine, Space},
    history::Record,
};
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use t3_client::{Command, Connection, Error, Event, ModelSelection, Shell, Thread, Workspace};
use t3_host::{Access, Listener, Options, token_digest};

#[path = "direct/workspace.rs"]
mod workspace;

#[path = "direct/terminal.rs"]
mod terminal;

#[path = "direct/images.rs"]
mod images;

#[path = "direct/session.rs"]
mod session;

#[path = "direct/web.rs"]
mod web;

#[path = "direct/workflows.rs"]
mod workflows;

#[path = "direct/copy.rs"]
mod copy;

#[path = "direct/outside.rs"]
mod outside;

#[path = "direct/acp.rs"]
mod acp;

const WAIT: Duration = Duration::from_secs(15);

fn token() -> String {
    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOKEN
        .get_or_init(|| {
            format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            )
        })
        .clone()
}

struct Fixture {
    engine: Engine,
    shown: Space,
    hidden: Space,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::with_builtin_stub(true)
    }
    fn with_builtin_stub(stub: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let space = |name: &str| {
            let folder = root.join(name);
            fs::create_dir(&folder).unwrap();
            Space {
                root: folder,
                name: name.into(),
                symbol: "O".into(),
                colors: (0, 0),
                model: Default::default(),
                instructions: Some(false),
            }
        };
        let shown = space("selected");
        let hidden = space("other");
        let engine = Engine::new(Some(Worker::start(root.join("profile"))));
        if stub {
            let program = root.join("local-provider");
            globe_testing::script(&program, include_str!("fixtures/provider.sh"));
            engine.use_program(program);
        }
        engine.set_spaces(vec![shown.clone(), hidden.clone()]);
        for project in [&shown, &hidden] {
            engine.load(&project.root, project.model.clone()).unwrap();
        }
        Self {
            engine,
            shown,
            hidden,
            _dir: dir,
        }
    }
    fn listen(&self, operate: bool) -> Listener {
        self.grant(Access {
            operate,
            ..Default::default()
        })
    }
    fn grant(&self, access: Access) -> Listener {
        Listener::start(
            self.engine.clone(),
            Options {
                project_id: self.shown.id(),
                access,
                token_digest: token_digest(&token()).unwrap(),
            },
        )
        .unwrap()
    }
    fn seed(&self, space: &Space, title: &str) -> String {
        let mut record = Record::new(space.root.clone());
        record.title = title.into();
        record
            .session
            .import_exchange("fixture prompt".into(), "fixture answer".into());
        record.sources.insert(0, Default::default());
        record.draft = "private draft".into();
        self.engine
            .adopt(record, Default::default())
            .id()
            .to_owned()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

struct Client {
    connection: Connection,
    receiver: mpsc::Receiver<Event>,
}

impl Client {
    fn new(listener: &Listener, secret: &str) -> Self {
        let endpoint = format!("http://127.0.0.1:{}", listener.port());
        let connection = Connection::connect(&endpoint, secret).unwrap();
        Self::from_connection(connection)
    }
    fn from_connection(connection: Connection) -> Self {
        let events = connection.events().clone();
        let (send, receiver) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(event) = events.recv_blocking() {
                if send.send(event).is_err() {
                    break;
                }
            }
        });
        Self {
            connection,
            receiver,
        }
    }
    #[track_caller]
    fn next(&self) -> Event {
        self.receiver.recv_timeout(WAIT).unwrap()
    }
    fn start(&self, operate: bool) -> Shell {
        self.start_with_files(operate, false)
    }
    fn start_with_files(&self, operate: bool, files: bool) -> Shell {
        let Event::Config(config) = self.next() else {
            panic!("missing config")
        };
        assert_eq!(config.can_operate, operate);
        assert_eq!(config.can_upload_images, operate);
        assert_eq!(config.can_upload_files, operate);
        assert_eq!(config.can_read_files, files);
        assert!(!config.can_use_terminal);
        let Event::Shell(view) = self.next() else {
            panic!("missing shell")
        };
        view
    }
    fn send(&self, command: Command) {
        self.connection.send(command).unwrap();
    }
    #[track_caller]
    fn wait_for<T>(&self, what: &str, mut ready: impl FnMut(Event) -> Option<T>) -> T {
        let end = Instant::now() + WAIT;
        while Instant::now() < end {
            match self.next() {
                Event::Error(error) | Event::Disconnected(error) => panic!("{what}: {error}"),
                event => {
                    if let Some(found) = ready(event) {
                        return found;
                    }
                }
            }
        }
        panic!("timed out waiting for {what}")
    }

    fn until_reply(&self, reply: &str) -> Thread {
        self.wait_for("assistant reply", |event| match event {
            Event::Thread(detail)
                if detail
                    .messages
                    .iter()
                    .any(|m| m.role == "assistant" && m.text == reply && !m.streaming) =>
            {
                Some(detail)
            }
            _ => None,
        })
    }
}

#[test]
fn read_access_is_limited_to_one_project_and_excludes_drafts() {
    let f = Fixture::new();
    let id = f.seed(&f.shown, "Included thread");
    let other = f.seed(&f.hidden, "Excluded thread");
    let mut draft = Record::new(f.shown.root.clone());
    draft.draft = "Never an exported title".into();
    f.engine.adopt(draft, Default::default());
    let server = f.listen(false);
    let denied = Client::new(&server, &"0a".repeat(32));
    assert!(matches!(
        denied.next(),
        Event::Disconnected(Error::Authentication)
    ));
    let reader = Client::new(&server, &token());
    let view = reader.start(false);
    assert_eq!(view.projects.len(), 1);
    assert_eq!(view.projects[0].id, f.shown.id());
    assert_eq!(view.threads.len(), 1);
    assert_eq!(view.threads[0].id, id);
    assert_eq!(view.threads[0].title, "Included thread");
    reader.send(Command::Open(other.clone()));
    assert!(matches!(
        reader.next(),
        Event::ThreadEnded { thread_id, error: Error::Rejected } if thread_id == other
    ));
    reader.send(Command::Open(id));
    let detail = reader.until_reply("fixture answer");
    let text: Vec<_> = detail.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(text, ["fixture prompt", "fixture answer"]);
    assert!(detail.approvals.is_empty());
    reader.send(Command::Send {
        images: Vec::new(),
        steer: None,
        thread: view.threads[0].clone(),
        model_selection: None,
        text: "blocked".into(),
    });
    assert!(matches!(
        reader.next(),
        Event::Error(Error::PermissionDenied)
    ));
    assert!(!f.shown.root.join("deliveries").exists());
}

#[test]
fn a_turn_and_its_follow_up_reach_the_provider_and_another_client() {
    let f = Fixture::new();
    let server = f.listen(true);
    let writer = Client::new(&server, &token());
    let second = Client::new(&server, &token());
    assert!(writer.start(true).threads.is_empty());
    assert!(second.start(true).threads.is_empty());
    writer.send(Command::Launch {
        images: Vec::new(),
        plan: false,
        project_id: f.shown.id(),
        title: "On the native host".into(),
        workspace: Workspace::Root,
        model_selection: ModelSelection::new("claudeAgent", "default"),
        text: "First".into(),
    });
    let mut launched = None;
    let mut latest = None;
    for _ in 0..40 {
        match writer.next() {
            Event::Launched(id) => launched = Some(id),
            Event::Shell(shell) => latest = shell.threads.first().cloned(),
            Event::Error(error) | Event::Disconnected(error) => panic!("launch: {error}"),
            _ => {}
        }
        if launched.is_some() && latest.as_ref().is_some_and(|s| s.status == "completed") {
            break;
        }
    }
    let id = launched.unwrap();
    let thread = latest.unwrap();
    assert_eq!(thread.id, id);
    assert_eq!(thread.runtime_mode, "approval-required");
    writer.send(Command::Open(id.clone()));
    writer.until_reply("reply 1");
    second.send(Command::Open(id));
    second.until_reply("reply 1");
    writer.send(Command::Send {
        images: Vec::new(),
        steer: None,
        thread,
        model_selection: None,
        text: "Second".into(),
    });
    let detail = second.until_reply("reply 2");
    let echoed = writer.until_reply("reply 2");
    assert_eq!(
        echoed.messages.last().unwrap().id,
        detail.messages.last().unwrap().id
    );
    assert_eq!(detail.messages.len(), 4);
    assert_eq!(detail.messages[2].text, "Second");
    assert_eq!(
        fs::read_to_string(f.shown.root.join("deliveries")).unwrap(),
        "1\n2\n"
    );
    assert!(!f.hidden.root.join("deliveries").exists());
}

#[test]
fn live_requests_cross_the_socket_and_reach_only_the_matching_provider() {
    use serde_json::{Value, json};
    use t3_client::{Decision, DraftAnswer};
    for prompt in ["approval", "question", "blocked"] {
        let f = Fixture::new();
        let server = f.listen(true);
        let writer = Client::new(&server, &token());
        assert!(writer.start(true).threads.is_empty());
        writer.send(Command::Launch {
            project_id: f.shown.id(),
            title: "Interactive agent".into(),
            model_selection: ModelSelection::new("claudeAgent", "default"),
            workspace: Workspace::Root,
            plan: false,
            images: vec![],
            text: prompt.into(),
        });
        let id = writer.wait_for("thread launch", |event| match event {
            Event::Launched(id) => Some(id),
            _ => None,
        });
        writer.send(Command::Open(id.clone()));
        let detail = writer.wait_for("live provider request", |event| match event {
            Event::Thread(thread)
                if thread.id == id
                    && match prompt {
                        "approval" => !thread.approvals.is_empty(),
                        "question" => !thread.questions.is_empty(),
                        _ => !thread.messages.is_empty(),
                    } =>
            {
                Some(thread)
            }
            _ => None,
        });

        // Observe the same native engine using a separate read-only lease.
        // Even while the provider is waiting its request data is private.
        let read_only = f.listen(false);
        let reader = Client::new(&read_only, &token());
        let shell = reader.start(false);
        let row = shell.threads.iter().find(|row| row.id == id).unwrap();
        reader.send(Command::Open(id.clone()));
        let public = reader.wait_for("read-only projection", |event| match event {
            Event::Thread(thread) if thread.id == id => Some(thread),
            _ => None,
        });
        assert!(public.questions.is_empty() && public.approvals.is_empty());
        assert_eq!(public.messages[0].text, prompt);
        match prompt {
            "approval" => {
                let request = &detail.approvals[0];
                assert_eq!(request.kind, "command");
                assert!(request.prompt.contains("Read a test file"));
                assert!(!request.prompt.contains("cat example"));
                assert_eq!(
                    request
                        .options
                        .iter()
                        .map(|o| o.decision)
                        .collect::<Vec<_>>(),
                    [Decision::Accept, Decision::Decline]
                );
                writer.send(Command::Respond {
                    thread_id: id.clone(),
                    request_id: request.id.clone(),
                    decision: Decision::Decline,
                });
            }
            "question" => {
                let request = detail.questions[0].clone();
                assert_eq!(request.questions[0].question, "Which?");
                assert!(request.questions[1].multi_select);
                let pick = |values: &[&str]| DraftAnswer {
                    selected: values.iter().map(|s| s.to_string()).collect(),
                    text: None,
                };
                writer.send(Command::Answer {
                    thread_id: id.clone(),
                    drafts: [
                        (request.questions[0].id.clone(), pick(&["B"])),
                        (request.questions[1].id.clone(), pick(&["D", "C"])),
                    ]
                    .into(),
                    request,
                });
            }
            _ => writer.send(Command::Interrupt {
                thread_id: id.clone(),
                run_id: row.active_run_id.clone().unwrap(),
            }),
        }
        writer.wait_for("dispatch acknowledgement", |event| {
            matches!(event, Event::Accepted { thread_id } if thread_id == id).then_some(())
        });
        let status = if prompt == "blocked" {
            "interrupted"
        } else {
            "completed"
        };
        reader.wait_for("terminal status", |event| match event {
            Event::Shell(shell)
                if shell
                    .threads
                    .iter()
                    .any(|r| r.id == id && r.status == status && r.active_run_id.is_none()) =>
            {
                Some(())
            }
            _ => None,
        });
        let received = fs::read_to_string(f.shown.root.join("received")).unwrap();
        let frames: Vec<Value> = received
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(
            frames.len(),
            2,
            "{prompt} must receive one prompt and one response"
        );
        let response = &frames[1]["response"]["response"];
        match prompt {
            "approval" => assert_eq!(response["behavior"], "deny"),
            "question" => assert_eq!(
                response["updatedInput"]["answers"],
                json!({"Which?":"B","What else?":"D, C"})
            ),
            _ => assert_eq!(frames[1]["request"]["subtype"], "interrupt"),
        }
        assert!(!f.hidden.root.join("received").exists());
    }
}

#[test]
fn removing_the_project_ends_incomplete_handshakes_and_authenticated_connections() {
    let f = Fixture::new();
    let mut server = f.listen(false);
    let mut stalled = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port())).unwrap();
    stalled.set_read_timeout(Some(WAIT)).unwrap();
    stalled.write_all(b"GET / HTTP/1.1\r\n").unwrap();
    let reader = Client::new(&server, &token());
    reader.start(false);
    f.engine.set_spaces(vec![f.hidden.clone()]);
    let until = Instant::now() + WAIT;
    while !server.is_closed() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    server.close();
    assert!(matches!(reader.next(), Event::Disconnected(_)));
    if let Err(error) = stalled.read_exact(&mut [0; 1]) {
        assert!(matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
        ));
    } else {
        panic!("incomplete handshake received a response");
    }
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, server.port())).is_err());
    assert!(f.engine.spaces().iter().any(|s| s.id() == f.hidden.id()));
}

#[test]
fn http_and_upgrade_check_host_origin_and_token_on_each_connection() {
    let f = Fixture::new();
    let server = f.listen(false);
    let port = server.port();
    let request = |url: &str, host: &str, headers: &str| {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        write!(
            stream,
            "GET {url} HTTP/1.1\r\nHost: {host}:{port}\r\n{headers}\r\n"
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        assert!(!reply.contains(&token()));
        reply
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap()
    };
    let address = "127.0.0.1";
    let auth = format!("Authorization: Bearer {}\r\n", token());
    assert_eq!(request("/.well-known/t3/environment", address, ""), 200);
    assert_eq!(request("/api/auth/session", address, &auth), 200);
    assert_eq!(request("/api/auth/session", address, ""), 401);
    assert_eq!(request("/api/auth/session", address, &auth.repeat(2)), 400);
    assert_eq!(request("/api/auth/session", "offsite.invalid", &auth), 403);
    assert_eq!(
        request(
            "/api/auth/session",
            address,
            &format!("{auth}Origin: https://other.invalid\r\n")
        ),
        403
    );
    assert_eq!(request("/ws?orchestrationProtocol=2", address, ""), 401);
    for url in [
        "/ws?orchestrationProtocol=2&token=secret",
        "/ws?orchestrationProtocol=2&orchestrationProtocol=1",
        "/ws?clientCapabilities=foo",
        "/ws?orchestrationProtocol=1&frameParts=1",
        "/ws?orchestrationProtocol=2&dpop=proof",
    ] {
        assert_eq!(request(url, address, &auth), 404);
    }
    assert!(token_digest("not a random token").is_none());
}

fn verify_upstream(fixture: &Fixture, script: &str, input: serde_json::Value) {
    use globe_core::process::{Leftovers, Limit, capture};
    use std::process::{Command, Stdio};
    let node = std::env::var_os("T3_NODE").expect("absolute path to Node");
    let script = globe_testing::t3_script(script);
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(input.to_string().as_bytes()).unwrap();
    drop(writer);
    let mut verify = Command::new(&node);
    verify
        .arg(&script)
        .env_clear()
        .env("HOME", fixture._dir.path())
        .env("PATH", "/usr/bin:/bin")
        .current_dir(fixture._dir.path())
        .stdin(reader)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let result = capture(
        &mut verify,
        Duration::from_secs(40),
        Limit::Complete(1 << 20),
        Leftovers::Stop,
        |_| false,
    )
    .unwrap();
    assert!(
        result.status.success(),
        "contract test: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
#[ignore = "needs the checkout's shared web/mobile client runtime and T3_NODE"]
fn upstream_runtime_opens_a_native_session() {
    let fixture = Fixture::new();
    fixture.repository();
    let branch = std::process::Command::new("/usr/bin/git")
        .current_dir(&fixture.shown.root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "branch",
            "release/fixture",
            "HEAD",
        ])
        .status()
        .unwrap();
    assert!(branch.success());
    let thread = fixture.seed(&fixture.shown, "Visible");
    let hidden = fixture.seed(&fixture.hidden, "Private");
    for (project, writer) in [(&fixture.shown, &thread), (&fixture.hidden, &hidden)] {
        fixture
            .engine
            .set_home_widget(
                &project.id(),
                writer,
                serde_json::json!({
                    "title": project.name,
                    "elements": [
                        {"type":"counter","label":"Tests","value":1},
                        {"type":"list","toggleable":true,"items":[{"text":"Review","done":false}]}
                    ]
                }),
            )
            .unwrap();
    }
    let mut record = Record::new(fixture.shown.root.clone());
    record.title = "Long history".into();
    for turn in 0..58 {
        record
            .session
            .import_exchange(format!("prompt {turn}"), format!("answer {turn}"));
    }
    let history = fixture.engine.adopt(record, Default::default());
    let listener = fixture.grant(Access {
        operate: true,
        edit_files: true,
        terminal: true,
        ..Default::default()
    });
    let code = listener.issue_guest_code().unwrap();
    verify_upstream(
        &fixture,
        "verify-host-client.mjs",
        serde_json::json!({
            "port": listener.port(), "token": token(), "project": fixture.shown.id(),
            "thread": thread, "hidden": hidden, "history": history.id(), "code": code,
        }),
    );
    let widgets = |space: &Space| fixture.engine.home_widgets(&space.id()).unwrap();
    assert_eq!(widgets(&fixture.shown)["widgets"], serde_json::json!([]));
    assert_eq!(widgets(&fixture.hidden)["widgets"][0]["threadId"], hidden);
    assert_eq!(
        fs::read_to_string(fixture.shown.root.join("deliveries")).unwrap(),
        "1\n2\n"
    );
    let bases: Vec<_> = fixture
        .engine
        .project_threads(&fixture.shown)
        .iter()
        .filter_map(|handle| {
            handle
                .read_open(|thread| {
                    thread
                        .record()
                        .worktree()
                        .and_then(|tree| tree.base.clone())
                })
                .flatten()
        })
        .collect();
    assert_eq!(bases, ["release/fixture"]);
}

#[test]
#[ignore = "needs the checkout's shared web/mobile client runtime and T3_NODE"]
fn upstream_mobile_runs_an_existing_task_from_a_visible_widget() {
    use globe_engine::engine::cli::schedules::{Destination, Schedule, Spec, State, Task};
    let fixture = Fixture::new();
    fixture.repository();
    let project = fixture.shown.id();
    let writer = fixture.seed(&fixture.shown, "Tasks");
    let task = Task {
        id: "5cfca285-8dea-458c-8650-0488d3f64cf3".into(),
        created_ms: Some(1_700_000_000_123),
        revision: 1,
        spec: Spec {
            title: "Review changes".into(),
            prompt: "Local task instructions".into(),
            project: project.clone(),
            model: Default::default(),
            destination: Destination::New {
                worktree: false,
                plan: false,
            },
            schedule: Schedule::Interval { minutes: 45 },
        },
        history: Vec::new(),
        state: State::Paused,
    };
    let file = fixture._dir.path().join("profile/scheduled-tasks.json");
    let saved = serde_json::to_vec(&[&task]).unwrap();
    globe_engine::saved_file::prepare(file.parent().unwrap(), |out| out.write_all(&saved))
        .unwrap()
        .persist_noclobber(&file)
        .unwrap();
    fixture.engine.enable_schedules();
    fixture
        .engine
        .set_home_widget(
            &project,
            &writer,
            serde_json::json!({
                "title":"Dashboard","elements":[{"type":"button","label":"Check",
                  "action":{"type":"runTask","scheduledTaskId":task.id}}]
            }),
        )
        .unwrap();
    let listener = fixture.grant(Access {
        operate: true,
        edit_files: true,
        terminal: true,
        ..Default::default()
    });
    verify_upstream(
        &fixture,
        "verify-host-client.mjs",
        serde_json::json!({
            "port": listener.port(), "token": token(), "project": project, "button":task.id,
        }),
    );
    let tasks: Vec<Task> = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(tasks[0].history.len(), 1);
    assert_eq!(tasks[0].state, State::Paused);
}

#[test]
#[ignore = "needs the checkout's upstream Effect schemas and T3_NODE"]
fn upstream_schemas_accept_the_native_protocol() {
    for operate in [false, true] {
        let fixture = Fixture::new();
        fixture.repository();
        if operate {
            // A real upload larger than the normal two-MiB WebSocket frame.
            use image::{
                ImageEncoder,
                codecs::png::{CompressionType, FilterType, PngEncoder},
            };
            let mut image = Vec::new();
            PngEncoder::new_with_quality(
                &mut image,
                CompressionType::Uncompressed,
                FilterType::NoFilter,
            )
            .write_image(
                &vec![120; 1024 * 768 * 3],
                1024,
                768,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
            assert!(image.len() > 2 * 1024 * 1024);
            fs::write(fixture._dir.path().join("large.png"), image).unwrap();
        }
        let listener = fixture.grant(Access {
            operate,
            changes: operate,
            workflows: false,
            mcp_apps: false,
            files: operate,
            edit_files: operate,
            terminal: operate,
            git_write: false,
            issues: false,
            edit_issues: false,
        });
        let input = serde_json::json!({"port":listener.port(),"token":token(),"operate":operate,"project":fixture.shown.id()});
        verify_upstream(&fixture, "verify-serve.mjs", input);
        let deliveries = fixture.shown.root.join("deliveries");
        if operate {
            assert_eq!(fs::read_to_string(deliveries).unwrap(), "1\n2\n");
        } else {
            assert!(!deliveries.exists());
        }
    }
}
