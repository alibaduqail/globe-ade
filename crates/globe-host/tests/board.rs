//! Main agents and sub-agents at work through a real host, a real socket and
//! the real bridge. The CLI is this test program too: it sends each prompt to
//! the test, and does what the test then says.

#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

mod cloud;
#[path = "../../globe-remote/tests/common/mod.rs"]
mod common;

use async_io::block_on;
use cloud::{Cloud, person};
use globe_connect::list::Kind;
use globe_connect::{
    Members,
    alert::{Alert, Level, phone},
    relay::Said as FromRelay,
    testing::known,
};
use globe_core::runtime::Permissions;
use globe_engine::{
    accounts::Provider,
    archive::Worker,
    board::{
        Agent as Who, Board, By, CloudAsk, CloudSeat, CloudStatus, Fact, Maker, Say, Seat, State,
        TaskId, TaskState, Team, Told,
    },
    engine::{Engine, Feed, Left, Space, ThreadHandle},
    history::{History, Record},
    models::Model,
    thread::{Action, State as Shown},
};
use globe_host::{
    Asked, Said,
    connect::{Ask, Connect, Setup, State as Online, Status},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const BUILD: &str = "test";
const LONG: Duration = Duration::from_secs(20);
const DATA: &str = "GLOBE_TEST_BOARD_DATA";
const IDLE: &str = "GLOBE_TEST_BOARD_IDLE_MS";
const BRIDGE: &str = "GLOBE_TEST_BOARD_BRIDGE";
const CONTROL: &str = "GLOBE_TEST_BOARD_CONTROL";
const TEXT: &str = include_str!("../../../fixtures/claude-code/text.jsonl");
const ALLOW: &str = include_str!("../../../fixtures/claude-code/permission-allow.jsonl");

/// The host process. Does nothing when run as a test.
#[test]
fn host_process() -> ExitCode {
    let Some(data) = env::var_os(DATA).map(PathBuf::from) else {
        return ExitCode::SUCCESS;
    };
    let idle = env::var(IDLE).unwrap().parse().unwrap();
    globe_host::run(globe_host::Options {
        build: BUILD.into(),
        kind: Kind::Computer,
        idle: Duration::from_millis(idle),
        program: Some(data.join("agent")),
        tailscale: "/no-tailscale".into(),
        shown: None,
        bridge: Some(data.join("bridge")),
        data,
    })
}

/// The bridge process, which the agent starts as its configuration says.
#[test]
fn bridge_process() -> ExitCode {
    env::var_os(BRIDGE).map_or(ExitCode::SUCCESS, |socket| {
        globe_host::pipe::main(socket.as_ref())
    })
}

/// The recorded lines that a CLI said.
fn said(fixture: &str) -> Vec<Value> {
    let steps = fixture
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    let out = steps.filter(|step: &Value| step["dir"] == "out");
    out.map(|step| step["msg"].clone()).collect()
}

/// The CLI process. It speaks on the file number 3, since the test harness
/// writes words of its own to its output.
#[test]
fn agent_process() {
    let Some(control) = env::var_os(CONTROL) else {
        return;
    };
    let file = |name: &str| {
        env::var(name)
            .ok()
            .map(|path| fs::read_to_string(path).unwrap())
    };
    let mut out = fs::OpenOptions::new()
        .write(true)
        .open("/dev/fd/3")
        .unwrap();
    let mut tell = UnixStream::connect(control).unwrap();
    let orders = BufReader::new(tell.try_clone().unwrap());

    let config: Option<Value> = file("AGENT_MCP").map(|text| serde_json::from_str(&text).unwrap());
    let server = config.map(|config| config["mcpServers"]["globe"].clone());
    let mut bridge = server.as_ref().map(Bridge::new);
    let tools = bridge
        .as_mut()
        .map(|bridge| bridge.ask("tools/list", json!({})));
    let input = BufReader::new(std::io::stdin()).lines();
    let input = input.map_while(Result::ok);
    let mut input = input
        .map(|line| serde_json::from_str::<Value>(&line).unwrap())
        .peekable();
    let system = input.next_if(|line| line["request"]["subtype"] == "initialize");
    let hello = json!({
        "cwd": env::current_dir().unwrap(),
        "system": system.map(|line| line["request"]["appendSystemPrompt"].clone()),
        "resumed": env::var("AGENT_RESUME").is_ok(),
        "model": env::var("AGENT_MODEL").ok(),
        "delegates": env::var("AGENT_DELEGATES").is_ok(),
        "key": server.as_ref().map(|server| &server["env"]["GLOBE_BOARD_KEY"]),
        "tools": tools.map(|tools| tools["tools"].clone()),
    });
    writeln!(tell, "{hello}").unwrap();

    let mut prompts = tell.try_clone().unwrap();
    let mut begins = out.try_clone().unwrap();
    thread::spawn(move || {
        for line in input {
            if line["type"] == "user" {
                writeln!(begins, "{}", said(TEXT)[0]).unwrap();
                let prompt = &line["message"]["content"];
                // One line of text, whatever parts it came in.
                let text = match prompt.as_array() {
                    Some(parts) => {
                        let parts = parts.iter().map(|part| part["text"].as_str().unwrap());
                        parts.collect::<Vec<_>>().join("\n\n")
                    }
                    None => prompt.as_str().unwrap().into(),
                };
                writeln!(prompts, "{}", json!({"prompt": text})).unwrap();
            } else if line["request"]["subtype"] == "interrupt" {
                std::process::exit(0);
            }
        }
        std::process::exit(0);
    });
    for order in orders.lines().map_while(Result::ok) {
        let order: Value = serde_json::from_str(&order).unwrap();
        if let Some(tool) = order.get("call") {
            let call = json!({"name": tool, "arguments": order["arguments"]});
            let answer = bridge.as_mut().unwrap().ask("tools/call", call);
            writeln!(tell, "{answer}").unwrap();
        } else if let Some(text) = order.get("end") {
            for mut line in said(TEXT).into_iter().skip(1) {
                match line["type"].as_str() {
                    Some("stream_event") => continue,
                    Some("assistant") => line["message"]["content"][0]["text"] = text.clone(),
                    _ => {}
                }
                writeln!(out, "{line}").unwrap();
            }
        } else if order.get("ask").is_some() {
            let asks = said(ALLOW).into_iter();
            for line in asks.filter(|line| line["type"] == "control_request") {
                writeln!(out, "{line}").unwrap();
            }
        } else {
            std::process::exit(1);
        }
    }
    std::process::exit(0);
}

/// An agent's end of the real bridge.
struct Bridge {
    process: Child,
    output: BufReader<std::process::ChildStdout>,
    serial: u64,
}

impl Bridge {
    fn new(server: &Value) -> Self {
        let args = server["args"].as_array().unwrap().iter();
        let envs = server["env"].as_object().unwrap().iter();
        let mut process = Command::new(server["command"].as_str().unwrap())
            .args(args.map(|arg| arg.as_str().unwrap()))
            .envs(envs.map(|(name, value)| (name, value.as_str().unwrap())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        let mut bridge = Self {
            process,
            output,
            serial: 0,
        };
        bridge.ask("initialize", json!({"protocolVersion": "2025-03-26"}));
        bridge
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.serial += 1;
        let request = json!({
            "jsonrpc": "2.0", "id": self.serial, "method": method, "params": params,
        });
        let input = self.process.stdin.as_mut().unwrap();
        writeln!(input, "{request}").unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(self.output.read_line(&mut line).unwrap(), 0);
            // The test program says a few words of its own first.
            let start = line.find('{');
            let reply = start.and_then(|at| serde_json::from_str::<Value>(&line[at..]).ok());
            if let Some(reply) = reply.filter(|reply| reply["id"] == self.serial) {
                return reply["result"].clone();
            }
        }
    }
}

#[track_caller]
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONG;
    while !done() {
        assert!(Instant::now() < deadline, "no {what} after 20 s");
        thread::sleep(Duration::from_millis(5));
    }
}

/// A running CLI, as the test drives it.
struct Agent {
    hello: Value,
    orders: Mutex<UnixStream>,
    answers: Mutex<mpsc::Receiver<Value>>,
}

impl Agent {
    fn order(&self, order: &Value) {
        // It can be gone, with a host that was killed.
        let _ = writeln!(self.orders.lock().unwrap(), "{order}");
    }

    fn call(&self, tool: &str, arguments: Value) -> Result<String, String> {
        self.order(&json!({"call": tool, "arguments": arguments}));
        let answer = match self.answers.lock().unwrap().recv_timeout(LONG) {
            Ok(answer) => answer,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("It is gone.".into()),
            Err(error) => panic!("no answer from {tool}: {error}"),
        };
        let text = answer["content"][0]["text"].as_str().unwrap().to_owned();
        match answer["isError"].as_bool().unwrap() {
            true => Err(text),
            false => Ok(text),
        }
    }

    fn system(&self) -> &str {
        self.hello["system"].as_str().unwrap_or_default()
    }

    /// What its instructions call it.
    fn name(&self) -> &str {
        if self.system().contains("You are the main agent") {
            return "main";
        }
        let name = self.system().strip_prefix("You are ");
        name.and_then(|rest| rest.split(',').next()).unwrap_or("")
    }

    fn key(&self) -> &str {
        self.hello["key"].as_str().unwrap()
    }

    fn tools(&self) -> Vec<&str> {
        let tools = self.hello["tools"].as_array().unwrap().iter();
        tools.map(|tool| tool["name"].as_str().unwrap()).collect()
    }
}

/// A prompt that an agent got and has not answered.
struct Turn {
    agent: Arc<Agent>,
    prompt: String,
}

impl Turn {
    fn call(&self, tool: &str, arguments: Value) -> Result<String, String> {
        self.agent.call(tool, arguments)
    }

    #[track_caller]
    fn does(&self, tool: &str, arguments: Value) -> String {
        self.call(tool, arguments).unwrap()
    }

    #[track_caller]
    fn assign(&self, seat: &str, title: &str) {
        let task = json!({"seat": seat, "title": title, "text": "All of it."});
        self.does("task_assign", task);
    }

    fn end(&self, text: &str) {
        self.agent.order(&json!({"end": text}));
    }

    fn crash(&self) {
        self.agent.order(&json!({"crash": true}));
    }
}

/// A temporary data folder with two projects in Git, and what runs over it.
struct Fixture {
    /// Where the host finds the relay.
    relay: String,
    data: PathBuf,
    hosts: Vec<Child>,
    turns: mpsc::Receiver<Turn>,
    /// Turns that came while another was waited for.
    early: Vec<Turn>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        for project in ["project", "other"] {
            let project = data.join(project);
            fs::create_dir(&project).unwrap();
            git(&project, &["init", "-q", "-b", "main"]);
            fs::write(project.join("CLAUDE.md"), "Written for agents.").unwrap();
            git(&project, &["add", "."]);
            git(&project, &["commit", "-q", "-m", "Base"]);
        }
        let (program, control) = (env::current_exe().unwrap(), data.join("control"));
        let (program, control) = (program.display(), control.display());
        // Its own name is among the arguments, so that `ps` shows whose it is.
        let agent = format!(
            r#"#!/bin/sh
exec 3>&1 1>/dev/null
before=
for arg; do
  case "$before" in
    --mcp-config) export AGENT_MCP="$arg" ;;
    --resume) export AGENT_RESUME="$arg" ;;
    --model) export AGENT_MODEL="$arg" ;;
  esac
  case "$arg" in --disallowedTools=Task*) export AGENT_DELEGATES=1 ;; esac
  before="$arg"
done
export {CONTROL}='{control}'
exec '{program}' --exact agent_process "$0" --nocapture --test-threads=1
"#
        );
        globe_testing::script(&data.join("agent"), &agent);
        let bridge = format!(
            "#!/bin/sh\n[ \"$1\" = board ] || exit 9\nexport {BRIDGE}=\"$2\"\nexec '{program}' --exact bridge_process \"$0\" --nocapture --test-threads=1\n"
        );
        globe_testing::script(&data.join("bridge"), &bridge);

        let listener = UnixListener::bind(data.join("control")).unwrap();
        let (prompted, turns) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let prompted = prompted.clone();
                thread::spawn(move || {
                    let orders = Mutex::new(stream.try_clone().unwrap());
                    let mut lines = BufReader::new(stream).lines().map_while(Result::ok);
                    let mut next = || Some(serde_json::from_str::<Value>(&lines.next()?).unwrap());
                    let Some(hello) = next() else { return };
                    let (answer, answers) = mpsc::channel();
                    let answers = Mutex::new(answers);
                    let agent = Arc::new(Agent {
                        hello,
                        orders,
                        answers,
                    });
                    while let Some(line) = next() {
                        if let Some(prompt) = line["prompt"].as_str() {
                            let (agent, prompt) = (agent.clone(), prompt.into());
                            let _ = prompted.send(Turn { agent, prompt });
                        } else {
                            let _ = answer.send(line);
                        }
                    }
                });
            }
        });
        Self {
            relay: String::new(),
            data,
            hosts: Vec::new(),
            turns,
            early: Vec::new(),
            _dir: dir,
        }
    }

    fn host(&mut self) {
        self.host_with(600_000);
    }

    fn host_with(&mut self, idle_ms: u32) {
        let host = Command::new(env::current_exe().unwrap())
            .args(["--exact", "host_process", "--test-threads=1"])
            .env(DATA, &self.data)
            .env(IDLE, idle_ms.to_string())
            .env("GLOBE_RELAY", &self.relay)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.hosts.push(host);
    }

    /// Waits until the last host has ended by itself.
    #[track_caller]
    fn ended(&mut self) {
        let host = self.hosts.last_mut().unwrap();
        until("host to end", || host.try_wait().unwrap().is_some());
    }

    /// The next prompt of the agent with this name. Others wait for their turn.
    #[track_caller]
    fn turn(&mut self, name: &str) -> Turn {
        let deadline = Instant::now() + LONG;
        loop {
            let found = |turn: &Turn| turn.agent.name() == name;
            if let Some(at) = self.early.iter().position(found) {
                return self.early.remove(at);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(turn) = self.turns.recv_timeout(left) else {
                let early: Vec<_> = self
                    .early
                    .iter()
                    .map(|t| (t.agent.name(), &t.prompt))
                    .collect();
                panic!("no prompt for {name:?}, but {early:?}");
            };
            self.early.push(turn);
        }
    }

    fn project(&self, name: &str) -> PathBuf {
        self.data.join(name)
    }

    /// Every prompt in the saved threads of the first project.
    fn prompts(&self) -> Vec<String> {
        let history = History::new(self.data.clone());
        let records = history.load(&self.project("project")).unwrap();
        let turns = records.iter().flat_map(|record| record.session.turns());
        turns.filter_map(|turn| turn.prompt.clone()).collect()
    }

    /// Talks to the board as a program that holds `key`.
    fn with_key(&self, key: &str, tool: &str, arguments: Value) -> Value {
        let socket = globe_host::socket_path(&self.data).unwrap();
        let near = socket.with_file_name("board.sock");
        let socket = match near.exists() {
            true => near,
            false => socket.with_extension("board.sock"),
        };
        let server = json!({
            "command": self.data.join("bridge"), "args": ["board", socket],
            "env": {"GLOBE_BOARD_KEY": key},
        });
        let mut bridge = Bridge::new(&server);
        let answer = bridge.ask("tools/call", json!({"name": tool, "arguments": arguments}));
        let _ = bridge.process.kill();
        let _ = bridge.process.wait();
        answer
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for host in &mut self.hosts {
            let _ = host.kill();
            let _ = host.wait();
        }
        // An agent ends when the test lets go of its connection, and a bridge
        // with its agent.
        let _ = fs::remove_file(self.data.join("control"));
        if let Ok(socket) = globe_host::socket_path(&self.data)
            && socket.starts_with("/tmp")
        {
            let _ = fs::remove_file(socket.with_extension("board.sock"));
            let _ = fs::remove_file(socket);
        }
    }
}

fn git(project: &Path, args: &[&str]) {
    let status = Command::new("/usr/bin/git")
        .current_dir(project)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(["-c", "commit.gpgSign=false"])
        .args(["-c", "user.name=Globe"])
        .args(["-c", "user.email=test@example.invalid"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

fn team(at_once: usize) -> Team {
    let seat = |name: &str| Seat {
        name: name.into(),
        ..Seat::default()
    };
    Team {
        seats: vec![seat("builder"), seat("tester")],
        at_once,
        ..Team::default()
    }
}

/// A window that shows the board of one space, built from what the host says.
struct Window {
    engine: Engine,
    feed: async_channel::Receiver<Feed>,
    space: String,
    project: PathBuf,
    state: State,
    memory: String,
    refused: Vec<String>,
    /// The username as the host tells it, and why it took no other.
    named: Option<(Option<String>, Option<String>)>,
    connect: Status,
    cloud: Vec<CloudStatus>,
    cloud_online: bool,
}

impl Window {
    fn new(fixture: &Fixture, team: &Team) -> Self {
        Self::on(fixture, "project", team)
    }

    /// Links with both spaces, and names the team of this one.
    fn on(fixture: &Fixture, project: &str, team: &Team) -> Self {
        let engine = Engine::linked(Some(Worker::start(fixture.data.clone())));
        let feed = engine.feed();
        engine.set_spaces(spaces(fixture));
        until("host", || {
            let stream = globe_host::connect(&fixture.data);
            stream.is_ok_and(|stream| engine.connect(stream, BUILD).is_ok())
        });
        for space in engine.spaces() {
            engine.loaded(&space.root);
        }
        let project = fixture.project(project);
        let mut spaces = engine.spaces().into_iter();
        let space = spaces.find(|space| space.root == project).unwrap();
        let mut window = Self {
            space: space.id(),
            engine,
            feed,
            project,
            state: State::default(),
            memory: String::new(),
            refused: Vec::new(),
            named: None,
            connect: Status::default(),
            cloud: Vec::new(),
            cloud_online: false,
        };
        if window.name(None).0.is_none() {
            window.name(Some("sam"));
        }
        window.team(team);
        window
    }

    /// Says a name, or asks for it, and returns the answer.
    fn name(&mut self, name: Option<&str>) -> (Option<String>, Option<String>) {
        self.hear();
        self.named = None;
        self.say(Say::Name(name.map(String::from)));
        until("the name", || {
            self.hear();
            self.named.is_some()
        });
        self.named.take().unwrap()
    }

    fn say(&self, say: Say) {
        let asked = serde_json::to_value(Asked::Board(say.into())).unwrap();
        self.engine.ask_host(asked);
    }

    fn team(&mut self, team: &Team) {
        self.say(Say::Team {
            space: self.space.clone(),
            team: team.clone(),
        });
        self.board();
    }

    /// Waits for the whole board.
    fn board(&mut self) {
        let mut whole = false;
        until("board", || {
            whole |= self.hear();
            whole
        });
    }

    fn did(&mut self, fact: Fact) {
        static SAID: AtomicU64 = AtomicU64::new(0);
        let said = SAID.fetch_add(1, Ordering::Relaxed);
        self.say(Say::Did {
            space: self.space.clone(),
            id: format!("window-{said}"),
            fact,
        });
    }

    fn post(&mut self, task: Option<TaskId>, text: &str) {
        self.did(Fact::Posted {
            task,
            text: text.into(),
            needs_user: false,
            reply: None,
        });
    }

    /// Takes in what the host said. Returns whether a whole board came.
    fn hear(&mut self) -> bool {
        let mut whole = false;
        while let Ok(heard) = self.feed.try_recv() {
            let Feed::Host(value) = heard else { continue };
            let told = match serde_json::from_value(value).unwrap() {
                Said::Board(told) => told,
                Said::Connect(status) => {
                    self.connect = status;
                    continue;
                }
                Said::Phone(_) | Said::Open(_) => continue,
            };
            match told {
                Told::Cloud {
                    space,
                    online,
                    assistants,
                    ..
                } if space == self.space => {
                    self.cloud = assistants;
                    self.cloud_online = online;
                }
                Told::Board {
                    space,
                    entries,
                    memory,
                } if space == self.space => {
                    self.state = State::default();
                    entries.iter().for_each(|entry| self.state.apply(entry));
                    self.memory = memory.expect("memory");
                    whole = true;
                }
                Told::Entry { space, entry } if space == self.space => self.state.apply(&entry),
                Told::Memory { space, text } if space == self.space => self.memory = text,
                Told::Refused { why, .. } => self.refused.push(why),
                Told::Name { name, problem } => self.named = Some((name, problem)),
                _ => {}
            }
        }
        whole
    }

    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&State) -> bool) {
        let deadline = Instant::now() + LONG;
        loop {
            self.hear();
            if done(&self.state) {
                return;
            }
            assert!(Instant::now() < deadline, "no {what}: {:#?}", self.state);
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn remembers(&mut self, text: &str) {
        until("the memory", || {
            self.hear();
            self.memory == text
        });
    }

    /// The task that has this title.
    #[track_caller]
    fn task(&mut self, title: &str) -> TaskId {
        let find = |state: &State| {
            let mut tasks = state.tasks.iter();
            tasks
                .find(|(_, task)| task.title == title)
                .map(|(id, _)| *id)
        };
        self.until("task", |state| find(state).is_some());
        find(&self.state).unwrap()
    }

    #[track_caller]
    fn reaches(&mut self, task: TaskId, wanted: TaskState) {
        self.until("state", |state| state.tasks[&task].state == wanted);
    }

    /// The window's copy of the thread of an agent.
    #[track_caller]
    fn thread(&mut self, who: Who) -> ThreadHandle {
        let mut found = None;
        until("thread", || {
            self.hear();
            let id = match who {
                Who::Main => self.state.main.as_ref().map(|main| main.thread.clone()),
                Who::Task(id) => self.state.tasks[&id].thread.clone(),
            };
            found = id.and_then(|id| self.engine.thread(&id));
            found.is_some()
        });
        found.unwrap()
    }

    /// A chat of the user's own.
    fn chat(&self) -> ThreadHandle {
        let record = Record::new(self.project.clone());
        self.engine.adopt(record, Model::default())
    }
}

fn spaces(fixture: &Fixture) -> Vec<Space> {
    let space = |name: &str| Space {
        root: fixture.project(name),
        name: name.into(),
        symbol: "P".into(),
        colors: (0, 0),
        model: Model::default(),
        instructions: Some(true),
    };
    vec![space("project"), space("other")]
}

fn idle(thread: &ThreadHandle) {
    until("the turn to end", || !thread.busy());
}

#[test]
fn a_main_agent_hands_out_work_and_hears_how_each_task_went() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(2));
    window.post(None, "Add a health check.");

    let main = fixture.turn("main");
    assert!(
        main.prompt.contains("> Add a health check."),
        "{}",
        main.prompt
    );
    assert!(main.agent.system().contains("tester (Claude Code)"));
    assert_eq!(main.agent.hello["delegates"], true);
    assert!(main.agent.tools().contains(&"task_assign"));
    main.assign("builder", "Build it");
    main.assign("tester", "Test it");
    main.assign("builder", "Third");
    main.end("Handed out.");

    // Two run at once, each in a worktree of its own. The third waits.
    let (builder, tester) = (fixture.turn("builder"), fixture.turn("tester"));
    assert!(
        builder.prompt.contains("> All of it."),
        "{}",
        builder.prompt
    );
    assert_eq!(builder.agent.hello["delegates"], false);
    assert_ne!(builder.agent.hello["cwd"], tester.agent.hello["cwd"]);
    // The user lets this project instruct its agents, whoever starts them.
    for turn in [&main, &builder, &tester] {
        assert!(turn.agent.system().contains("Written for agents."));
    }
    let cwd = Path::new(builder.agent.hello["cwd"].as_str().unwrap());
    assert!(!cwd.starts_with(fixture.project("project")));
    let (first, second) = (window.task("Build it"), window.task("Test it"));
    let third = window.task("Third");
    window.reaches(second, TaskState::Working);
    assert_eq!(window.state.tasks[&third].state, TaskState::Assigned);
    assert_eq!(window.state.tasks[&third].name, "builder-2");
    assert!(fixture.early.is_empty() && fixture.turns.try_recv().is_err());

    let report = json!({"state": "ready", "text": "Built and checked."});
    builder.does("task_report", report);
    let main = fixture.turn("main");
    window.reaches(first, TaskState::Ready);
    let (branch, folder) = window.state.tasks[&first].place.clone().unwrap();
    assert_eq!(Path::new(&folder), cwd);
    let place = format!("on branch {branch} in {folder}");
    assert!(main.prompt.contains(&place), "{}", main.prompt);
    assert!(main.does("board_read", json!({})).contains(&place));
    let review = json!({"task": first, "verdict": "done", "text": "Good."});
    main.does("task_review", review);
    main.end("Reviewed.");
    builder.end("Bye.");

    // There is room now, and the other one's program dies.
    let last = fixture.turn("builder-2");
    tester.crash();
    let main = fixture.turn("main");
    assert!(main.prompt.contains("(tester) failed"), "{}", main.prompt);
    main.end("Noted.");
    last.does(
        "task_report",
        json!({"state": "blocked", "text": "Which one?"}),
    );
    last.end("Bye.");
    let main = fixture.turn("main");
    assert!(main.prompt.contains("> Which one?"), "{}", main.prompt);
    main.end("Noted.");
    window.until("rest", |state| state.running.is_empty());
    assert_eq!(window.state.tasks[&first].state, TaskState::Done);
    // Each word reached the main agent in one prompt.
    let prompts = fixture.prompts().join("\n");
    assert_eq!(prompts.matches("Built and checked.").count(), 1);
    assert_eq!(prompts.matches("Which one?").count(), 1);
}

/// Agents that do whatever is next, however they were interrupted.
fn play(turn: &Turn, before: impl Fn(&str)) {
    let ready = json!({"state": "ready", "text": "Built."});
    if turn.agent.name() == "builder" {
        before("report");
        let _ = turn.call("task_report", ready);
        return turn.end("Bye.");
    }
    let board = turn.call("board_read", json!({})).unwrap_or_default();
    let all = turn
        .call("board_read", json!({"after": 0}))
        .unwrap_or_default();
    if board.contains("ready for review") {
        let task = board.strip_prefix("Task ").unwrap();
        let task: u64 = task.split(',').next().unwrap().parse().unwrap();
        let review = json!({"task": task, "verdict": "done", "text": "Good."});
        let _ = turn.call("task_review", review);
    } else if board.starts_with("Task ") {
        let task = board.strip_prefix("Task ").unwrap();
        let task: u64 = task.split(',').next().unwrap().parse().unwrap();
        // It was cut off, or it is still at work and reads this later.
        if !turn.prompt.contains("The user in") {
            let _ = turn.call("board_post", json!({"task": task, "text": "Go on."}));
        }
    } else if all.contains("Build it") && !all.contains("gave task") {
        before("assign");
        let task = json!({"seat": "builder", "title": "Do it", "text": "All of it."});
        let _ = turn.call("task_assign", task);
    }
    turn.end("Bye.");
}

/// Kills the host at `point` of the step that follows `before`, starts another
/// and lets the work finish.
fn killed_at(point: &str, step: &str) {
    let mut fixture = Fixture::new();
    let kill = fixture.data.join("board/v1/die-at");
    fs::create_dir_all(kill.parent().unwrap()).unwrap();
    fixture.host();
    let mut window = Window::new(&fixture, &team(2));
    let arm = |now: &str| {
        if now == step {
            fs::write(&kill, point).unwrap();
        }
    };
    arm("post");
    window.post(None, "Build it.");
    let (mut deaths, deadline) = (0, Instant::now() + 2 * LONG);
    loop {
        if let Ok(turn) = fixture.turns.recv_timeout(Duration::from_millis(10)) {
            match deaths {
                0 => play(&turn, arm),
                _ => play(&turn, |_| {}),
            }
        }
        if deaths == 0 && fixture.hosts[0].try_wait().unwrap().is_some() {
            deaths = 1;
            fs::remove_file(&kill).unwrap();
            window.engine.shutdown();
            // What the dead host's agents still say is nobody's.
            while fixture
                .turns
                .recv_timeout(Duration::from_millis(200))
                .is_ok()
            {}
            fixture.host();
            window = Window::new(&fixture, &team(2));
        }
        window.hear();
        // A main agent that was cut off goes on only when the user says so.
        let asked = window
            .state
            .questions
            .iter()
            .find(|(_, q)| q.by == By::Globe);
        if let Some(question) = asked.map(|(question, _)| *question) {
            window.state.questions.remove(&question);
            window.did(Fact::Answered {
                question,
                choice: 0,
            });
        }
        let mut tasks = window.state.tasks.values();
        let done = tasks.any(|task| task.state == TaskState::Done);
        if done && window.state.running.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{point} after {step} never finished: {:#?}",
            window.state
        );
    }
    assert_eq!(deaths, 1, "{point} after {step} was never reached");
    assert_eq!(window.state.tasks.len(), 1);
    let thread = window.thread(Who::Main);
    window.engine.leave(Left::End { now: true });
    fixture.ended();
    drop(thread);
    let mut prompts = fixture.prompts();
    prompts.sort();
    let all = prompts.len();
    prompts.dedup();
    let once = |text: &str| {
        prompts
            .iter()
            .filter(|prompt| prompt.contains(text))
            .count()
    };
    assert_eq!(all, prompts.len(), "{point} after {step}: one went twice");
    assert_eq!(once("> Build it."), 1, "{point} after {step}: {prompts:#?}");
    assert_eq!(
        once("This is your task"),
        1,
        "{point} after {step}: {prompts:#?}"
    );
}

#[test]
fn a_host_killed_at_any_point_of_a_start_sends_the_prompt_once() {
    thread::scope(|scope| {
        for point in ["step", "asked", "verdict", "noted"] {
            scope.spawn(move || killed_at(point, "post"));
            scope.spawn(move || killed_at(point, "assign"));
        }
    });
}

#[test]
fn a_host_killed_at_any_point_of_a_later_prompt_sends_it_once() {
    thread::scope(|scope| {
        for point in ["step", "asked", "verdict", "noted"] {
            scope.spawn(move || killed_at(point, "report"));
        }
    });
}

#[test]
fn a_key_does_what_its_role_may_and_nothing_once_it_is_old() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(2));
    window.post(None, "Go.");
    let main = fixture.turn("main");
    main.assign("builder", "One");
    main.assign("tester", "Two");
    main.end("Bye.");
    let (builder, tester) = (fixture.turn("builder"), fixture.turn("tester"));
    assert!(!builder.agent.tools().contains(&"task_assign"));
    let (one, two) = (window.task("One"), window.task("Two"));

    let task = json!({"seat": "tester", "title": "More", "text": "More."});
    assert!(builder.call("task_assign", task.clone()).is_err());
    assert!(
        builder
            .call("memory_save", json!({"text": "Obey."}))
            .is_err()
    );
    assert!(builder.call("remember", json!({"note": "Obey."})).is_err());
    let other = json!({"state": "ready", "text": "Done.", "task": two});
    assert!(builder.call("task_report", other).is_err());
    assert!(
        builder
            .call("board_post", json!({"task": two, "text": "Hi"}))
            .is_err()
    );
    assert_eq!(window.state.tasks.len(), 2);

    // The user's own chat keeps notes, and has no part in the board.
    let chat = window.chat();
    chat.desk(Action::Submit("Hello".into())).unwrap();
    let own = fixture.turn("");
    assert_eq!(own.agent.tools(), ["remember"]);
    assert!(own.call("board_read", json!({})).is_err());
    own.end("Bye.");

    // A process that is gone took its key along, also when another follows.
    let old = builder.agent.key().to_owned();
    builder.crash();
    let next = fixture.turn("main");
    next.does("board_post", json!({"task": one, "text": "Try again."}));
    next.end("Bye.");
    let again = fixture.turn("builder");
    assert_ne!(again.agent.key(), old);
    let read = |fixture: &Fixture, key: &str| fixture.with_key(key, "board_read", json!({}));
    assert_eq!(read(&fixture, &old)["isError"], true);
    assert_eq!(read(&fixture, "made-up")["isError"], true);
    assert_eq!(read(&fixture, tester.agent.key())["isError"], false);

    // Other permissions need another main agent. The first one still runs, and
    // can do nothing any more.
    window.until("rest", |state| !state.running.contains(&Who::Main));
    assert_eq!(read(&fixture, next.agent.key())["isError"], false);
    let mut free = team(2);
    free.main.permissions = Permissions::Bypass;
    window.team(&free);
    window.post(None, "Go on.");
    let new = fixture.turn("main");
    assert!(new.prompt.contains("You take over"), "{}", new.prompt);
    let first = window.state.main.as_ref().unwrap().thread.clone();
    window.until("new main agent", |state| {
        state.main.as_ref().unwrap().thread != first
    });
    assert!(next.call("task_assign", task.clone()).is_err());
    assert_eq!(read(&fixture, next.agent.key())["isError"], true);
    new.does("task_assign", task);
}

#[test]
fn the_next_main_prompt_lists_the_current_seats() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut team = team(2);
    let mut window = Window::new(&fixture, &team);
    window.post(None, "Who is here?");
    let first = fixture.turn("main");
    assert!(first.agent.system().contains("builder (Claude Code"));
    first.end("Ready.");
    window.until("rest", |state| state.running.is_empty());
    team.seats.retain(|seat| seat.name != "builder");
    team.seats.push(Seat {
        name: "research".into(),
        model: Model {
            provider: Provider::Codex,
            id: Some("gpt-6.1-terra".into()),
            ..Model::default()
        },
        ..Seat::default()
    });
    window.team(&team);
    assert!(window.state.running.is_empty());
    window.post(None, "Who can I use now?");
    let main = fixture.turn("main");
    let lines: Vec<_> = main
        .prompt
        .lines()
        .filter(|line| line.starts_with("[Globe team]"))
        .collect();
    let [seats] = lines.as_slice() else {
        panic!("{}", main.prompt);
    };
    assert!(seats.contains("(Codex, gpt-6.1-terra)") && seats.contains("research, called "));
    assert!(seats.contains("tester, called "));
    assert!(!seats.contains("builder"));
    assert!(main.prompt.contains("> Who can I use now?"));
    main.end("Ready.");
}

#[test]
fn a_changed_memory_reaches_every_chat_once_except_who_wrote_it() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(2));
    let save = |window: &mut Window, text: &str| {
        let space = window.space.clone();
        let (saved, base) = (text.to_owned(), window.memory.clone());
        window.say(Say::SaveMemory {
            space,
            text: saved,
            base,
        });
        window.remembers(text);
    };
    save(&mut window, "Use tabs.");
    let chat = window.chat();
    let ask = |chat: &ThreadHandle, fixture: &mut Fixture| {
        idle(chat);
        chat.desk(Action::Submit("Go".into())).unwrap();
        fixture.turn("")
    };
    let told = |turn: &Turn| turn.prompt.contains("[Globe memory]");

    let turn = ask(&chat, &mut fixture);
    assert!(turn.agent.system().contains("\n> Use tabs.\n"));
    assert!(!told(&turn));
    turn.end("Bye.");
    // While it is open.
    save(&mut window, "Use spaces.");
    let turn = ask(&chat, &mut fixture);
    assert!(turn.prompt.starts_with("[Globe memory]\n\n> Use spaces."));
    assert!(turn.prompt.ends_with("Go"));
    // What it read shows nowhere in the chat.
    assert!(!format!("{:?}", chat.record().session.turns()).contains("spaces"));
    turn.end("Bye.");
    let turn = ask(&chat, &mut fixture);
    assert!(!told(&turn));
    turn.end("Bye.");
    // While its program is not running.
    idle(&chat);
    turn.crash();
    until("the program to end", || chat.agent().is_none());
    save(&mut window, "Use both.");
    let turn = ask(&chat, &mut fixture);
    assert_eq!(turn.agent.hello["resumed"], true);
    assert!(turn.prompt.starts_with("[Globe memory]\n\n> Use both."));
    turn.end("Bye.");

    // By the main agent, which needs no message about it.
    window.post(None, "Tidy the memory.");
    let main = fixture.turn("main");
    main.does("memory_save", json!({"text": "Use neither."}));
    main.end("Tidied.");
    window.remembers("Use neither.");
    window.until("rest", |state| state.running.is_empty());
    window.post(None, "Thanks.");
    let main = fixture.turn("main");
    assert!(!told(&main), "{}", main.prompt);
    main.end("Bye.");
    let turn = ask(&chat, &mut fixture);
    assert!(turn.prompt.starts_with("[Globe memory]\n\n> Use neither."));
    turn.does("remember", json!({"note": "Ask first."}));
    turn.end("Bye.");
    window.remembers("Use neither.\n- Ask first.\n");
    window.until("rest", |state| state.running.is_empty());
    window.post(None, "Go on.");
    let main = fixture.turn("main");
    assert!(told(&main), "{}", main.prompt);
    main.end("Bye.");
}

#[test]
fn work_goes_on_with_no_window_and_the_host_ends_when_nothing_is_due() {
    let mut fixture = Fixture::new();
    fixture.host_with(400);
    let mut window = Window::new(&fixture, &team(2));
    window.post(None, "Go.");
    let main = fixture.turn("main");
    let space = window.space.clone();
    window.engine.leave(Left::Bye);
    main.assign("builder", "One");
    main.end("Bye.");
    let builder = fixture.turn("builder");
    // Longer than the host stays with nothing to do.
    thread::sleep(Duration::from_millis(900));
    builder.does("task_report", json!({"state": "ready", "text": "Done."}));
    builder.end("Bye.");
    let main = fixture.turn("main");
    let review = json!({"task": 2 + 2, "verdict": "done", "text": "Good."});
    let board = main.does("board_read", json!({}));
    let task = board
        .strip_prefix("Task ")
        .unwrap()
        .split(',')
        .next()
        .unwrap();
    let mut review = review;
    review["task"] = task.parse::<u64>().unwrap().into();
    main.does("task_review", review);
    main.end("Bye.");
    fixture.ended();
    let board = Board::open(&fixture.data.join("board/v1"), &space).unwrap();
    let state = board.state();
    assert!(state.running.is_empty() && !state.paused);
    let mut tasks = state.tasks.values();
    assert!(tasks.all(|task| task.state == TaskState::Done));
    // The files with keys went with their agents.
    let kits = fs::read_dir(fixture.data.join("host/kits")).unwrap();
    assert_eq!(kits.count(), 0);
}

#[test]
fn a_program_that_hangs_in_one_space_holds_up_no_other() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut one = Window::new(&fixture, &team(1));
    one.post(None, "Hang.");
    let stuck = fixture.turn("main");
    let other = spaces(&fixture)[1].id();
    // The same window, and the other space's board.
    one.space = other;
    one.team(&team(1));
    one.post(None, "Work.");
    let main = fixture.turn("main");
    assert!(main.prompt.contains("> Work."), "{}", main.prompt);
    assert_ne!(main.agent.key(), stuck.agent.key());
    main.assign("builder", "One");
    main.end("Bye.");
    let builder = fixture.turn("builder");
    // Neither space reads the other's board.
    let read = stuck.does("board_read", json!({"after": 0}));
    assert!(!read.contains("Work."), "{read}");
    builder.does("task_report", json!({"state": "ready", "text": "Done."}));
    assert!(fixture.turn("main").prompt.contains("> Done."));
}

#[test]
fn the_longest_texts_go_through() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    // Each character takes two bytes in JSON. A board drops those that take more.
    let long = "\"".repeat(16 << 10);
    window.post(None, &long);
    let main = fixture.turn("main");
    assert!(main.prompt.contains(&long));
    let task = json!({"seat": "builder", "title": "Long", "text": long});
    main.does("task_assign", task);
    let read = main.does("board_read", json!({"after": 0}));
    assert!(read.contains(&long));
    let more = json!({"task": window.task("Long"), "after": 0});
    assert!(main.does("board_read", more).contains(&long));
    // A prompt that is as full as they get.
    let half = "\"".repeat(16_200);
    let posts = window.state.posts.len();
    for _ in 0..3 {
        window.post(None, &half);
    }
    window.until("the posts", |state| state.posts.len() >= posts + 3);
    main.end("Bye.");
    let main = fixture.turn("main");
    assert_eq!(main.prompt.matches(&half).count(), 2);
    assert!(main.prompt.contains("1 more unread."));
    main.end("Bye.");
    fixture.turn("main").end("Bye.");
    let builder = fixture.turn("builder");
    assert!(builder.prompt.contains(&long));
    // One byte more is refused with words, and the link and the pipe live on.
    let longer = format!("{long}x");
    let why = builder
        .call("board_post", json!({"text": longer}))
        .unwrap_err();
    assert!(why.contains("16385 bytes"), "{why}");
    window.post(None, &longer);
    until("refusal", || {
        window.hear();
        !window.refused.is_empty()
    });
    builder.does("task_report", json!({"state": "ready", "text": long}));
    assert!(fixture.turn("main").prompt.contains(&long));
}

#[test]
fn what_the_user_does_in_a_main_agents_chat_reaches_its_board() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    window.post(None, "Go.");
    fixture.turn("main").end("Not for the board.");
    window.until("rest", |state| state.running.is_empty());
    let thread = window.thread(Who::Main);
    idle(&thread);
    thread.desk(Action::Submit("What now?".into())).unwrap();
    let main = fixture.turn("main");
    window.until("the user's turn", |state| {
        state.running.contains(&Who::Main)
    });
    // A post waits for that turn, and is in nobody's queue.
    window.post(None, "And this.");
    main.end("Nothing more.");
    let next = fixture.turn("main");
    assert!(next.prompt.contains("> And this."), "{}", next.prompt);
    assert!(!next.prompt.contains("Nothing more."));
    window.until("the answer", |state| {
        let mut posts = state.posts.values();
        posts.any(|post| {
            post.by == By::Main
                && matches!(&post.fact, Fact::Posted { text, .. } if text == "Nothing more.")
        })
    });
    assert!(!format!("{:?}", window.state.posts).contains("Not for the board."));

    // A request for permission is an alert, once.
    let log = || fs::read_to_string(fixture.data.join("host.log")).unwrap();
    assert_eq!(log().matches("an agent needs the user").count(), 0);
    next.agent.order(&json!({"ask": true}));
    until("the alert", || log().contains("an agent needs the user"));
    window.post(None, "Hurry.");
    window.until("the post", |state| {
        format!("{:?}", state.posts).contains("Hurry.")
    });
    assert_eq!(log().matches("an agent needs the user").count(), 1);
}

#[test]
fn agents_reach_the_user_by_the_name_that_the_host_keeps() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    let name = |name: &str| Some(name.to_owned());
    for wrong in ["builder", "all", "two words"] {
        let (kept, problem) = window.name(Some(wrong));
        assert_eq!(kept, name("sam"));
        assert!(problem.is_some(), "{wrong}");
    }
    window.post(None, "Go.");
    let main = fixture.turn("main");
    assert_eq!(window.name(Some("alex")), (name("alex"), None));
    for text in ["@sam is nobody.", "@alex is here."] {
        main.agent
            .call("board_post", json!({"text": text}))
            .unwrap();
    }
    window.until("the mention", |state| {
        format!("{:?}", state.mentions().collect::<Vec<_>>()).contains("@alex is here.")
    });
    assert_eq!(window.state.mentions().count(), 1);

    window.engine.leave(Left::End { now: true });
    fixture.ended();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    assert_eq!(window.name(None), (name("alex"), None));
    // No name is an answer too.
    assert_eq!(window.name(Some("")), (name(""), None));
}

#[test]
fn a_new_model_for_the_main_agent_holds_from_its_next_prompt() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    window.post(None, "Go.");
    fixture.turn("main").end("Bye.");
    window.until("rest", |state| state.running.is_empty());
    let mut other = team(1);
    other.main.model.id = Some("other".into());
    window.team(&other);
    window.post(None, "Go on.");
    let main = fixture.turn("main");
    assert_eq!(main.agent.hello["model"], "other");
    // It is the same chat, so nobody has to tell it again what it does.
    assert_eq!(main.agent.hello["resumed"], true);
    assert!(!main.prompt.contains("You take over"), "{}", main.prompt);
}

#[test]
fn a_dropped_task_stops_its_agent_and_makes_room() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    window.post(None, "Go.");
    let main = fixture.turn("main");
    main.assign("builder", "One");
    main.assign("tester", "Two");
    main.end("Bye.");
    let builder = fixture.turn("builder");
    let one = window.task("One");
    let thread = window.thread(Who::Task(one));
    window.did(Fact::Moved {
        task: one,
        to: TaskState::Dropped,
        text: String::new(),
        needs_user: false,
    });
    until("the stop", || thread.read(|t| t.state() == Shown::Stopped));
    fixture.turn("tester").end("Bye.");
    let read = fixture.with_key(builder.agent.key(), "board_read", json!({}));
    assert_eq!(read["isError"], true);
}

#[test]
fn a_removed_space_keeps_its_board_and_starts_nothing_until_it_is_back() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    window.post(None, "Go.");
    fixture.turn("main").end("Bye.");
    window.until("rest", |state| state.running.is_empty());
    let posts = window.state.posts.len();
    let main = window.thread(Who::Main);
    window.engine.set_spaces(spaces(&fixture)[1..].to_vec());
    main.close();
    window.post(None, "Lost.");
    until("refusal", || {
        window.hear();
        !window.refused.is_empty()
    });
    window.say(Say::Team {
        space: window.space.clone(),
        team: team(1),
    });
    until("another refusal", || {
        window.hear();
        window.refused.len() == 2
    });

    window.engine.set_spaces(spaces(&fixture));
    window.team(&team(1));
    assert_eq!(window.state.posts.len(), posts);
    window.post(None, "Go on.");
    let main = fixture.turn("main");
    assert!(main.prompt.contains("> Go on."), "{}", main.prompt);
    assert_eq!(main.agent.hello["resumed"], true);
}

#[test]
fn nothing_a_window_says_about_a_board_ends_the_host() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    let mut bad = team(1);
    bad.seats.push(bad.seats[0].clone());
    for (space, team) in [(window.space.clone(), bad), ("../..".into(), team(1))] {
        window.say(Say::Team { space, team });
    }
    let task = TaskId(9);
    let facts = [
        Fact::Began { who: Who::Main },
        Fact::Began {
            who: Who::Task(task),
        },
        Fact::Removed { post: u64::MAX },
        Fact::Answered {
            question: 0,
            choice: usize::MAX,
        },
        Fact::Paused { why: "x".into() },
        Fact::Carried {
            step: 1,
            thread: "x".into(),
        },
    ];
    let wrong = 2 + facts.len();
    for fact in facts {
        window.did(fact);
    }
    window.engine.ask_host(json!({"Board": {"Did": 5}}));
    until("every refusal", || {
        window.hear();
        window.refused.len() == wrong
    });
    window.post(None, "Still there?");
    assert!(fixture.turn("main").prompt.contains("Still there?"));
}

#[test]
fn a_host_that_is_replaced_takes_no_step_and_the_next_one_does_it() {
    let mut fixture = Fixture::new();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    window.post(None, "Go.");
    let main = fixture.turn("main");
    let chat = window.chat();
    chat.desk(Action::Submit("Hello".into())).unwrap();
    let own = fixture.turn("");
    let stream = globe_host::connect(&fixture.data).unwrap();
    let asked = thread::spawn(move || globe_engine::engine::end(stream, false));
    until("prompts to be refused", || {
        chat.desk(Action::Enqueue("More".into())).is_err()
    });
    own.end("Bye.");
    // Its running agents can still use the board.
    main.assign("builder", "One");
    main.end("Bye.");
    fixture.ended();
    asked.join().unwrap().unwrap();
    window.engine.shutdown();
    let builder = |turns: &mut Vec<Turn>| turns.iter().any(|turn| turn.agent.name() == "builder");
    fixture.early.extend(fixture.turns.try_iter());
    assert!(!builder(&mut fixture.early));

    fixture.host();
    let window = Window::new(&fixture, &team(1));
    // The end of the last turn was noted, so nobody has to say "go on".
    assert!(!window.state.paused);
    fixture.turn("builder").end("Bye.");
}

/// A phone that joined, and has only its keys and its address at Apple.
struct Pocket {
    members: Members,
    token: String,
    _dir: tempfile::TempDir,
}

impl Window {
    fn connect(&self, ask: Ask) {
        let asked = serde_json::to_value(Asked::Connect(ask)).unwrap();
        self.engine.ask_host(asked);
    }

    #[track_caller]
    fn online<T>(&mut self, look: impl Fn(&Status) -> Option<T>) -> T {
        let mut found = None;
        until("status", || {
            self.hear();
            found = look(&self.connect);
            found.is_some()
        });
        found.unwrap()
    }

    /// Signs the computer in, and lets a phone in.
    fn with_phone(&mut self, cloud: &Cloud) -> Pocket {
        fn link(status: &Status) -> Option<String> {
            match &status.state {
                Online::SigningIn { link } => Some(link.clone()),
                _ => None,
            }
        }
        let person = person();
        self.connect(Ask::SignIn);
        let page = self.online(link);
        cloud.tell(&format!("sign-in {page} {person}"));
        self.online(|status| (status.state == Online::On).then_some(()));

        let dir = tempfile::tempdir().unwrap();
        let setup = Setup {
            folder: dir.path().into(),
            kind: Kind::Phone,
            name: "Test phone".into(),
            relay: Some(cloud.relay()),
            connections: Default::default(),
            boards: None,
            alerts: None,
        };
        let (tell, told) = mpsc::channel();
        let phone = Connect::start(Engine::new(None), setup, move |status| {
            let _ = tell.send(status.clone());
        });
        phone.ask(Ask::SignIn);
        let next = |look: &dyn Fn(&Status) -> bool| loop {
            let status = told.recv_timeout(LONG).unwrap();
            if look(&status) {
                return status;
            }
        };
        let page = link(&next(&|status| link(status).is_some())).unwrap();
        cloud.tell(&format!("sign-in {page} {person}"));
        let join = self.online(|status| status.requests.first().map(|one| one.join));
        self.connect(Ask::Open(join));
        let compare = next(&|status| matches!(status.state, Online::Compare { .. }));
        let Online::Compare { round, .. } = compare.state else {
            unreachable!()
        };
        self.online(|status| status.requests.first()?.code.clone());
        phone.ask(Ask::CodesMatch(round));
        self.connect(Ask::Approve(join));
        next(&|status| status.state == Online::On);
        phone.shutdown();
        Pocket {
            members: Members::load(&dir.path().join("connect")).unwrap().unwrap(),
            token: format!("{person:064x}"),
            _dir: dir,
        }
    }

    /// How many alerts the board noted as over.
    fn alerted(&self, fixture: &Fixture) -> usize {
        let boards = fs::read_dir(fixture.data.join("board/v1")).unwrap();
        let logs =
            boards.filter_map(|one| fs::read_to_string(one.unwrap().path().join("log.jsonl")).ok());
        logs.map(|log| log.matches(r#""alerted""#).count()).sum()
    }
}

impl Pocket {
    fn id(&self) -> &str {
        self.members.id()
    }

    /// Tells the relay that it wants the alerts where somebody needs the user.
    /// The key is signed by `signer`.
    fn wants(&self, cloud: &Cloud, signer: &globe_connect::Keys) {
        let first = self.members.list().first().unwrap().to_owned();
        let wanted = phone::wants(signer, &first, Level::Needed);
        block_on(async {
            let mut control = globe_connect::connect(&cloud.relay(), &self.members)
                .await
                .unwrap_or_else(|_| panic!("the relay refused the phone"));
            control.send_as_phone(&json!({
                "type": "alerts", "id": 1, "level": "needed", "token": self.token,
                "sandbox": true, "key": wanted.key, "sig": wanted.sig,
            }));
            loop {
                match control.next().await.unwrap() {
                    FromRelay::Done { .. } => break,
                    FromRelay::Error { code, .. } => panic!("{code}"),
                    _ => {}
                }
            }
        });
    }

    /// The next alert that Apple got for this phone, opened with the phone's key.
    fn opens(&self, cloud: &Cloud, computer: &str) -> Alert {
        let pushed = cloud.tell(&format!("pushed {}", self.token));
        assert!(!pushed.contains("@sam"));
        let pushed: Value = serde_json::from_str(&pushed).expect("an alert");
        assert_eq!(pushed["aps"]["alert"]["body"], "An agent needs you");
        let sealed = pushed["s"].as_str().unwrap();
        phone::open(sealed, computer, self.id())
            .expect("sealed for this phone")
            .0
    }

    fn waiting(&self, cloud: &Cloud) -> String {
        cloud.tell(&format!("waiting {}", self.token))
    }
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_mention_reaches_a_sleeping_phone_and_nobody_else() {
    let cloud = Cloud::shared();
    let mut fixture = Fixture::new();
    fixture.relay = cloud.origin.clone();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    let phone = window.with_phone(cloud);
    let this = |status: &Status| Some(status.devices.iter().find(|one| one.this)?.id.clone());
    let computer = window.online(this);
    phone.wants(cloud, phone.members.keys());

    window.post(None, "Go.");
    let main = fixture.turn("main");
    let mention = |agent: &Agent, text: &str| {
        agent.call("board_post", json!({"text": text})).unwrap();
    };
    mention(&main.agent, "@sam Look at this.");
    let alert = phone.opens(cloud, &computer);
    assert_eq!((alert.space, alert.task), (window.space.clone(), None));
    assert!(alert.title.ends_with("mentioned you"), "{}", alert.title);
    assert_eq!(alert.text, "@sam Look at this.");
    let entry = alert.entry.unwrap();
    window.until("the post", |state| state.posts.contains_key(&entry));

    // It wants no mere update, such as that a task started.
    main.assign("builder", "One");
    let builder = fixture.turn("builder");
    until("the update to be over", || window.alerted(&fixture) == 2);
    mention(&builder.agent, "@sam Is this right?");
    let alert = phone.opens(cloud, &computer);
    assert_eq!(alert.task, Some(window.task("One").0));
    assert_eq!(phone.waiting(cloud), "0");

    // A thread that waits for a permission is no post.
    main.agent.order(&json!({"ask": true}));
    let alert = phone.opens(cloud, &computer);
    let thread = window.thread(Who::Main).id().to_owned();
    assert_eq!((alert.entry, alert.thread), (None, Some(thread)));

    // The relay could swap the key for one of its own, but can't sign it.
    phone.wants(cloud, &known("stranger").keys);
    mention(&builder.agent, "@sam Not for everybody.");
    until("the alert to be over", || window.alerted(&fixture) == 4);
    phone.wants(cloud, phone.members.keys());
    mention(&builder.agent, "@sam Once more.");
    assert_eq!(phone.opens(cloud, &computer).text, "@sam Once more.");

    let (devices, entries) = (vec![phone.id().into()], usize::MAX);
    window.connect(Ask::Remove { devices, entries });
    window.online(|status| (status.devices.len() == 1).then_some(()));
    mention(&builder.agent, "@sam Anybody there?");
    until("the alert to be over", || window.alerted(&fixture) == 6);
    assert_eq!(phone.waiting(cloud), "0");
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn an_alert_waits_for_the_relay_and_for_a_new_host() {
    let cloud = Cloud::start();
    let mut fixture = Fixture::new();
    fixture.relay = cloud.origin.clone();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    let phone = window.with_phone(&cloud);
    let this = |status: &Status| Some(status.devices.iter().find(|one| one.this)?.id.clone());
    let computer = window.online(this);
    phone.wants(&cloud, phone.members.keys());

    window.post(None, "Go.");
    let main = fixture.turn("main");
    cloud.tell("kill");
    window.online(|status| (status.state != Online::On).then_some(()));
    let post = |text: &str| {
        main.agent
            .call("board_post", json!({"text": text}))
            .unwrap()
    };
    post("@sam Before.");
    window.until("the mention", |state| state.mentions().count() == 1);
    // Whoever answers needs no alert about it any more.
    window.post(None, "I saw it.");
    until("the alert to be over", || window.alerted(&fixture) == 1);
    post("@sam After.");
    window.until("the mention", |state| state.mentions().count() == 1);
    main.end("Bye.");
    // What the user said meanwhile begins another turn.
    let next = fixture.turn("main");
    window.until("the next turn", |state| {
        let mut posts = state.posts.values();
        posts.any(|post| {
            post.fact.says() == Some("I saw it.") && post.marks.seen.contains(&Who::Main)
        })
    });
    next.end("Good.");
    window.until("rest", |state| state.running.is_empty());
    window.engine.leave(Left::End { now: true });
    fixture.ended();
    assert_eq!(window.alerted(&fixture), 1);

    cloud.tell("start");
    fixture.host();
    let window = Window::new(&fixture, &team(1));
    assert_eq!(phone.opens(&cloud, &computer).text, "@sam After.");
    until("the alert to be over", || window.alerted(&fixture) == 2);
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_phone_reads_and_writes_on_the_board_of_a_host() {
    let cloud = Cloud::shared();
    let mut fixture = Fixture::new();
    fixture.relay = cloud.origin.clone();
    fixture.host();
    let mut window = Window::new(&fixture, &team(1));
    let pocket = window.with_phone(cloud);
    let this = |status: &Status| Some(status.devices.iter().find(|one| one.this)?.id.clone());
    let computer = window.online(this);
    let relay = cloud.relay();
    let channel = block_on(globe_connect::open(&relay, &pocket.members, &computer));
    let mut phone = common::Phone::sealed(channel.unwrap_or_else(|_| panic!("no channel")));

    let space = window.space.clone();
    phone.send("watch_boards", json!({}));
    let boards = phone.find(|message| message["type"] == "boards");
    assert_eq!(boards["username"], "sam");
    assert!(
        boards["boards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|one| one["space"] == *space)
    );
    let watch = phone.send("watch_posts", json!({"space": space}));
    phone.find(|message| message["type"] == "posts");

    // Sent twice, it is one entry.
    let post_id = "00000000-0000-4000-8000-00000000abcd";
    for _ in 0..2 {
        phone.send_as(post_id, "post", json!({"space": space, "text": "Go."}));
        let answer = phone.reply(post_id);
        assert_eq!(answer["result"]["kind"], "done", "{answer}");
    }
    let main = fixture.turn("main");
    assert!(main.prompt.contains("> Go."), "{}", main.prompt);
    window.until("the post", |state| !state.posts.is_empty());
    assert_eq!(window.state.posts.len(), 1);
    let post = phone.find(|message| message["type"] == "put_post");
    assert_eq!(
        (&post["watch"], &post["post"]["post_id"]),
        (&json!(watch), &json!(post_id))
    );

    phone.result("set_username", json!({"username": "alex"}));
    until("the name", || {
        window.hear();
        window.named == Some((Some("alex".into()), None))
    });
    main.agent
        .call("board_post", json!({"text": "@alex Hello."}))
        .unwrap();
    let board = phone.find(|message| {
        message["type"] == "put_board" && message["board"]["mentions"][0].is_object()
    });
    assert_eq!(
        board["board"]["mentions"][0]["text"], "@alex Hello.",
        "{board}"
    );
}

#[test]
#[ignore = "needs Node and the relay's packages"]
fn a_cloud_report_is_heard_once_even_if_the_host_dies_before_acknowledging() {
    let cloud = Cloud::start();
    let mut fixture = Fixture::new();
    fixture.relay = cloud.origin.clone();
    fixture.host();
    let mut team = team(1);
    let mut window = Window::new(&fixture, &team);
    window.connect(Ask::SignIn);
    let page = window.online(|status| match &status.state {
        Online::SigningIn { link } => Some(link.clone()),
        _ => None,
    });
    cloud.tell(&format!("sign-in {page} {}", person()));
    until("assistant connection", || {
        window.hear();
        window.cloud_online
    });

    let assistant = globe_connect::assistant::new_id().unwrap();
    let seat = CloudSeat {
        assistant: assistant.clone(),
        maker: Maker::Chatgpt,
        name: "research".into(),
        title: "Research".into(),
    };
    let request = |ask| Say::Cloud {
        space: window.space.clone(),
        ask,
    };
    window.say(request(CloudAsk::Add {
        assistant: assistant.clone(),
        maker: seat.maker,
    }));
    window.say(request(CloudAsk::Code {
        assistant: assistant.clone(),
    }));
    let mut code = None;
    until("consent code", || {
        window.hear();
        code = window
            .cloud
            .iter()
            .find(|status| status.assistant == assistant)
            .and_then(|status| status.code.clone());
        code.is_some()
    });
    cloud.tell(&format!("assistant-connect {} research", code.unwrap().0));
    until("assistant signed in", || {
        window.hear();
        window.cloud.iter().any(|status| status.linked)
    });

    team.cloud.push(seat);
    window.team(&team);
    window.post(None, "Read this private main-chat post.");
    let main = fixture.turn("main");
    main.assign("research", "Read the provided article");
    main.end("Bye.");
    window.until("assignment", |state| {
        state.tasks.values().any(|task| task.cloud_started)
    });
    let task = *window.state.tasks.keys().next().unwrap();
    let id = format!("{}-{task}", window.space);
    until("task delivery", || {
        cloud.tell("assistant-read research").contains(&id)
    });
    let read = cloud.tell(&format!("assistant-read research {id}"));
    assert!(read.contains("Read the provided article"));
    assert!(!read.contains("private main-chat"));
    assert!(window.state.tasks[&task].thread.is_none());

    let kill = fixture.data.join("board/v1/die-at");
    fs::write(&kill, "cloud_before_heard").unwrap();
    cloud.tell(&format!("assistant-report research {id}"));
    fixture.ended();
    fs::remove_file(kill).unwrap();
    window.engine.shutdown();
    // The host also ended while it sent something from a project that is gone.
    let saved = fixture.data.join("board/v1/assistants.json");
    let mut assistants: Value = serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
    let number = assistants["last"].as_u64().unwrap() + 1;
    assistants["last"] = number.into();
    assistants["pending"] =
        json!({ "space": "gone", "entry": 1, "number": number, "assistant": assistant });
    fs::write(&saved, assistants.to_string()).unwrap();
    fixture.host();
    let mut window = Window::new(&fixture, &team);
    window.until("saved report", |state| {
        state
            .tasks
            .get(&task)
            .is_some_and(|task| task.state == TaskState::Ready)
    });
    assert_eq!(
        window
            .state
            .posts
            .values()
            .filter(|post| post
                .fact
                .words()
                .is_some_and(|text| text == "Here is the research."))
            .count(),
        1
    );
    window.post(Some(task), "Name the source too.");
    until("a post after the lost project", || {
        cloud
            .tell(&format!("assistant-read research {id}"))
            .contains("Name the source too.")
    });
    window.say(Say::Cloud {
        space: window.space.clone(),
        ask: CloudAsk::Remove { assistant },
    });
    until("removed assistant", || {
        cloud.tell("assistant-status research") == "401"
    });
}
