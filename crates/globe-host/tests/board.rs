//! A real host and window, with a scripted Claude that hands the test each
//! prompt and the Globe session that received it.
#![allow(clippy::disallowed_methods, clippy::unwrap_used, clippy::panic)]

use globe_engine::{
    archive::Worker,
    board::{Agent, Board, By, Fact, Say, Seat, State, Step, TaskState, Team, Told},
    engine::{Engine, Feed, Left, Space, cli, space_id},
    history::{Delivered, Delivery, History, Record},
    models::Model,
    thread::{Action, Reply, Thread},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const DATA: &str = "GLOBE_TEST_BOARD_DATA";
const CONTROL: &str = "GLOBE_TEST_BOARD_CONTROL";
const BUILD: &str = "test";
const LIMIT: Duration = Duration::from_secs(20);

#[test]
fn host_process() -> ExitCode {
    let Some(data) = env::var_os(DATA).map(PathBuf::from) else {
        return ExitCode::SUCCESS;
    };
    globe_host::run(globe_host::Options {
        shown: Some(data.join("shown")),
        program: Some(data.join("agent")),
        data,
        build: BUILD.into(),
        idle: Duration::from_secs(60),
        tailscale: "/no-tailscale".into(),
    })
}

#[test]
fn agent_process() {
    let Some(control) = env::var_os(CONTROL) else {
        return;
    };
    let config: Value =
        serde_json::from_slice(&fs::read(env::var_os("AGENT_MCP").unwrap()).unwrap()).unwrap();
    let server = &config["mcpServers"]["globe"];
    let mut out = fs::OpenOptions::new()
        .write(true)
        .open("/dev/fd/3")
        .unwrap();
    let fixture = include_str!("../../../fixtures/claude-code/text.jsonl");
    let steps: Vec<_> = fixture
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["dir"] == "out" && line["msg"]["type"] != "stream_event")
        .map(|line| line["msg"].clone())
        .collect();
    let (send, prompts) = mpsc::channel();
    thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let line: Value = serde_json::from_str(&line).unwrap();
            if line["request"]["subtype"] == "interrupt" {
                break;
            }
            if line["type"] == "user" && send.send(line).is_err() {
                break;
            }
        }
        std::process::exit(0);
    });
    for line in prompts {
        writeln!(out, "{}", steps[0]).unwrap();
        let mut socket = UnixStream::connect(&control).unwrap();
        let hello = json!({
            "key": server["env"]["GLOBE_SESSION"],
            "role": server["env"]["GLOBE_BOARD"],
            "thread": server["args"][2],
            "cwd": env::current_dir().unwrap(),
            "prompt": line["message"]["content"],
        });
        writeln!(socket, "{hello}").unwrap();
        let mut orders = BufReader::new(socket);
        let mut reply = String::new();
        if orders.read_line(&mut reply).unwrap() == 0 {
            break;
        }
        if reply.trim() == "ask permission" {
            let fixture = include_str!("../../../fixtures/claude-code/permission-allow.jsonl");
            let request = fixture
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .find(|step| step["msg"]["type"] == "control_request")
                .unwrap();
            writeln!(out, "{}", request["msg"]).unwrap();
            reply.clear();
            if orders.read_line(&mut reply).unwrap() == 0 {
                break;
            }
        }
        for mut step in steps.iter().skip(1).cloned() {
            if step["type"] == "assistant" {
                step["message"]["content"][0]["text"] = json!(reply.trim());
            }
            writeln!(out, "{step}").unwrap();
        }
    }
}

struct Turn {
    hello: Value,
    socket: UnixStream,
}

impl Turn {
    fn call(&self, data: &Path, name: &str, arguments: Value, id: &str) -> Result<Value, String> {
        let command = cli::Command::Agent {
            thread: self.hello["thread"].as_str().unwrap().into(),
            key: self.hello["key"].as_str().unwrap().into(),
            tool: Box::new(cli::Tool::Board {
                name: name.into(),
                arguments,
                request_id: id.into(),
            }),
        };
        match command.request(globe_host::connect(data).unwrap(), BUILD.into())? {
            cli::Reply::Tool(reply) => Ok(reply),
            _ => panic!("unexpected reply to {name}"),
        }
    }

    fn end(&mut self, text: &str) {
        writeln!(self.socket, "{text}").unwrap();
    }
}

struct Host {
    data: PathBuf,
    child: Child,
    turns: mpsc::Receiver<Turn>,
    reservations: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

impl Host {
    fn start() -> Self {
        Self::seeded(|_| {})
    }

    fn seeded(seed: impl FnOnce(&Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        for name in ["project", "other"] {
            let root = data.join(name);
            fs::create_dir(&root).unwrap();
            for args in [
                &["init", "-q", "-b", "main"][..],
                &["commit", "-q", "--allow-empty", "-m", "Base"],
            ] {
                let status = Command::new("git")
                    .current_dir(&root)
                    .args([
                        "-c",
                        "core.hooksPath=/dev/null",
                        "-c",
                        "commit.gpgSign=false",
                        "-c",
                        "user.name=Globe",
                        "-c",
                        "user.email=test@example.invalid",
                    ])
                    .args(args)
                    .status()
                    .unwrap();
                assert!(status.success());
            }
        }
        fs::create_dir(data.join("plain")).unwrap();
        seed(&data);
        let path = data.join("control");
        let listener = UnixListener::bind(&path).unwrap();
        let (send, turns) = mpsc::channel();
        let reservations = Arc::new(AtomicUsize::new(0));
        let charges = reservations.clone();
        thread::spawn(move || {
            for socket in listener.incoming().map_while(Result::ok) {
                // Host::drop can close its wakeup socket before accept returns.
                let mut line = String::new();
                if socket.set_read_timeout(Some(LIMIT)).is_err()
                    || !matches!(BufReader::new(&socket).read_line(&mut line), Ok(1..))
                {
                    break;
                }
                let hello = serde_json::from_str(&line).unwrap();
                charges.fetch_add(1, Ordering::Relaxed);
                if send.send(Turn { hello, socket }).is_err() {
                    break;
                }
            }
        });
        let program = env::current_exe().unwrap();
        let script = format!(
            r#"#!/bin/sh
exec 3>&1 1>/dev/null
while [ "$#" -gt 0 ]; do
    if [ "$1" = --mcp-config ]; then export AGENT_MCP="$2"; break; fi
    shift
done
export {CONTROL}='{}'
exec '{}' --exact agent_process "$0" --nocapture --test-threads=1
"#,
            path.display(),
            program.display()
        );
        globe_testing::script(&data.join("agent"), &script);
        let child = Self::launch(&data);
        Self {
            data,
            child,
            turns,
            reservations,
            _dir: dir,
        }
    }

    fn launch(data: &Path) -> Child {
        Command::new(env::current_exe().unwrap())
            .args(["--exact", "host_process", "--test-threads=1", "--nocapture"])
            .env(DATA, data)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn restart(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.child = Self::launch(&self.data);
    }

    fn open(&self) -> Window {
        let engine = Engine::linked(Some(Worker::read_only(self.data.clone())));
        let feed = engine.feed();
        let (send, heard) = mpsc::channel();
        let (changed, updates) = mpsc::sync_channel(1);
        thread::spawn(move || {
            while let Ok(update) = feed.recv_blocking() {
                if matches!(update, Feed::Lost) {
                    break;
                }
                let _ = changed.try_send(());
                if let Feed::Host(value) = update
                    && let globe_host::Say::Board(told) = serde_json::from_value(value).unwrap()
                    && send.send(told).is_err()
                {
                    break;
                }
            }
        });
        let spaces: Vec<_> = ["project", "other", "plain"]
            .map(|name| Space {
                root: self.data.join(name),
                name: name.into(),
                symbol: "P".into(),
                colors: (0, 0),
                model: Model::default(),
                instructions: None,
            })
            .into();
        let space = spaces[0].id();
        engine.set_spaces(spaces);
        let deadline = Instant::now() + LIMIT;
        while !globe_host::connect(&self.data)
            .is_ok_and(|stream| engine.connect(stream, BUILD).is_ok())
        {
            assert!(Instant::now() < deadline, "host did not start");
            thread::sleep(Duration::from_millis(5));
        }
        for space in engine.spaces() {
            engine.load(&space.root, space.model).unwrap();
        }
        let mut window = Window {
            engine,
            space,
            heard,
            updates,
            state: State::default(),
        };
        window.team();
        window
    }

    #[track_caller]
    fn turn(&self) -> Turn {
        self.turns.recv_timeout(LIMIT).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = UnixStream::connect(self.data.join("control"));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Window {
    engine: Engine,
    space: String,
    heard: mpsc::Receiver<Told>,
    updates: mpsc::Receiver<()>,
    state: State,
}

impl Window {
    fn say(&self, ask: Say) {
        self.engine
            .ask_host(serde_json::to_value(globe_host::Ask::Board(Box::new(ask))).unwrap());
    }

    fn team(&mut self) {
        self.limit(3);
    }

    fn limit(&mut self, at_once: usize) {
        self.say(Say::Team {
            space: self.space.clone(),
            team: Team {
                at_once,
                seats: vec![Seat {
                    name: "builder".into(),
                    ..Seat::default()
                }],
                ..Team::default()
            },
        });
        let selected = self.space.clone();
        self.until(|_, told| matches!(told, Told::Board { space, .. } if space == &selected));
    }

    fn post(&self, id: &str, text: &str) {
        self.say(Say::Did {
            space: self.space.clone(),
            id: id.into(),
            fact: Fact::Posted {
                task: None,
                text: text.into(),
                needs_user: false,
                reply: None,
            },
        });
    }

    #[track_caller]
    fn observed<T>(&self, id: &str, read: impl Fn(&Thread) -> Option<T>) -> T {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(value) = self.engine.thread(id).and_then(|handle| handle.read(&read)) {
                return value;
            }
            self.updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
        }
    }

    #[track_caller]
    fn until(&mut self, done: impl Fn(&State, &Told) -> bool) {
        let deadline = Instant::now() + LIMIT;
        loop {
            let told = self
                .heard
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("{error}: {:?}", self.state));
            match &told {
                Told::Board { space, entries, .. } if space == &self.space => {
                    self.state = State::default();
                    for entry in entries {
                        self.state.apply(entry);
                    }
                }
                Told::Chunk { space, entries } if space == &self.space => {
                    for entry in entries {
                        self.state.apply(entry);
                    }
                }
                Told::Entry { space, entry } if space == &self.space => self.state.apply(entry),
                Told::Cleared { space } if space == &self.space => self.state = State::default(),
                _ => {}
            }
            if done(&self.state, &told) {
                return;
            }
            if let Told::Refused { why, .. } = told {
                panic!("{why}");
            }
        }
    }
}

#[test]
fn a_retry_assigns_once_and_the_report_returns_to_the_same_main_thread() {
    let host = Host::start();
    let mut window = host.open();
    window.post("request", "Add a health check.");
    let mut main = host.turn();
    assert!(
        main.hello["prompt"]
            .to_string()
            .contains("Add a health check.")
    );
    let assign =
        json!({"clientRequestId":"build-1","seat":"builder","title":"Build it","text":"Test it."});
    for id in ["first", "retry"] {
        main.call(&host.data, "task_assign", assign.clone(), id)
            .unwrap();
    }
    let mut wrong = assign.clone();
    wrong["title"] = json!("Different work");
    assert!(
        main.call(&host.data, "task_assign", wrong, "changed")
            .is_err()
    );
    let mut builder = host.turn();
    let forged = cli::Command::Agent {
        thread: main.hello["thread"].as_str().unwrap().into(),
        key: builder.hello["key"].as_str().unwrap().into(),
        tool: Box::new(cli::Tool::Board {
            name: "board_read".into(),
            arguments: json!({}),
            request_id: "impersonate-main".into(),
        }),
    };
    assert!(
        forged
            .request(globe_host::connect(&host.data).unwrap(), BUILD.into())
            .is_err()
    );
    main.end("Handed out.");
    assert!(builder.hello["prompt"].to_string().contains("Test it."));
    assert_ne!(main.hello["cwd"], builder.hello["cwd"]);
    for turn in [&main, &builder] {
        assert_ne!(turn.hello["cwd"], json!(host.data.join("project")));
    }
    assert!(
        builder
            .call(&host.data, "task_assign", assign, "forbidden")
            .is_err()
    );
    let report = json!({"state":"ready","text":"Built and checked."});
    builder
        .call(&host.data, "task_report", report, "report")
        .unwrap();
    builder.end("Done.");
    let mut follow = host.turn();
    assert_eq!(follow.hello["thread"], main.hello["thread"]);
    assert!(
        follow.hello["prompt"]
            .to_string()
            .contains("Built and checked.")
    );
    window.until(|state, _| {
        state
            .tasks
            .values()
            .any(|task| task.state == TaskState::Ready)
    });
    assert_eq!(window.state.tasks.len(), 1);
    assert_eq!(host.reservations.load(Ordering::Relaxed), 3);
    let task = *window.state.tasks.keys().next().unwrap();
    follow
        .call(
            &host.data,
            "task_review",
            json!({"task":task,"verdict":"done","text":"Looks good."}),
            "review",
        )
        .unwrap();
    follow.end("Shipped.");
    window
        .until(|state, _| state.tasks[&task].state == TaskState::Done && state.running.is_empty());
    assert!(
        builder
            .call(&host.data, "board_read", json!({}), "late")
            .is_err()
    );
}

#[test]
fn a_stalled_worker_can_be_stopped_after_reconnect_and_does_not_block_another_project() {
    let host = Host::start();
    let mut window = host.open();
    window.post("user-1", "Build the index.");
    let mut main = host.turn();
    let args =
        json!({"clientRequestId":"index","seat":"builder","title":"Index","text":"Build it."});
    main.call(&host.data, "task_assign", args, "assign")
        .unwrap();
    main.end("Started.");
    let builder = host.turn();
    window.until(|state, _| state.tasks.values().any(|task| task.thread.is_some()));
    let task = *window.state.tasks.keys().next().unwrap();
    window.engine.leave(Left::Bye);
    drop(window);

    let mut window = host.open();
    let first = window.space.clone();
    assert_eq!(window.state.tasks[&task].state, TaskState::Working);
    window.space = space_id(&host.data.join("other"));
    window.team();
    assert!(window.state.posts.is_empty());
    window.post("user-1", "Second project's private request");
    let mut other = host.turn();
    assert!(
        other.hello["prompt"]
            .to_string()
            .contains("Second project's private request")
    );
    let seen = builder
        .call(&host.data, "board_read", json!({}), "read")
        .unwrap();
    assert!(
        !seen
            .to_string()
            .contains("Second project's private request")
    );
    other.end("OK");
    window.space = first;
    window.team();
    window.say(Say::Did {
        space: window.space.clone(),
        id: "drop".into(),
        fact: Fact::Moved {
            task,
            to: TaskState::Dropped,
            text: String::new(),
            needs_user: false,
        },
    });
    window.until(|state, _| {
        state.tasks[&task].state == TaskState::Dropped
            && !state.running.contains(&Agent::Task(task))
    });
    assert!(
        builder
            .call(
                &host.data,
                "board_post",
                json!({"text":"Too late."}),
                "late"
            )
            .is_err()
    );
}

#[test]
fn an_unused_board_writes_nothing_and_clearing_a_paused_board_keeps_its_memory() {
    let host = Host::start();
    let mut window = host.open();
    let space = window.space.clone();
    assert!(!host.data.join("board/v1").join(&space).exists());
    window.say(Say::Name(Some("sam".into())));
    window.until(
        |_, told| matches!(told,Told::Name { name:Some(name), problem: None } if name == "sam"),
    );
    window.say(Say::SaveMemory {
        space: space.clone(),
        text: "Use cargo.".into(),
        base: String::new(),
    });
    window.until(|_, told| matches!(told,Told::Memory { text, .. } if text == "Use cargo."));
    window.say(Say::SaveMemory {
        space: space.clone(),
        text: "Stale".into(),
        base: String::new(),
    });
    window.until(|_, told| matches!(told, Told::Refused { .. }));
    window.say(Say::Pause {
        space: space.clone(),
    });
    window.until(|state, _| state.paused);
    window.team();
    window.say(Say::Clear {
        space: space.clone(),
        last: 0,
    });
    window.until(|_, told| matches!(told, Told::Refused { .. }));
    window.say(Say::Clear {
        space: space.clone(),
        last: window.state.last,
    });
    window.until(|_, told| matches!(told, Told::Cleared { .. }));
    window.say(Say::Team {
        space,
        team: Team::default(),
    });
    window.until(|_, told| matches!(told, Told::Board { memory:Some(memory), entries, .. } if memory == "Use cargo." && entries.is_empty()));
    assert!(host.turns.try_recv().is_err());
}

#[test]
fn recovery_dispatches_an_unsent_step_once_and_never_repeats_a_delivered_prompt() {
    let id = "first";
    let text = "Check the README.";
    let mut host = Host::seeded(|data| {
        let space = space_id(&data.join("project"));
        let mut board = Board::open(&data.join("board/v1"), &space).unwrap();
        board.set_team(Team::default(), "sam", true).unwrap();
        board
            .user(
                id,
                Fact::Posted {
                    task: None,
                    text: text.into(),
                    needs_user: false,
                    reply: None,
                },
            )
            .unwrap();
        assert!(!board.steps().unwrap().is_empty());
    });
    let mut window = host.open();
    let turn = host.turn();
    window.until(|state, _| state.main.is_some());
    assert!(turn.hello["prompt"].to_string().contains(text));
    let original = window.state.main.as_ref().unwrap().thread.clone();
    host.restart();
    drop(window);
    let mut window = host.open();
    window.until(|state, _| state.running.is_empty());
    window.post(id, text);
    window.until(|_, told| matches!(told,Told::Entry { entry, .. } if entry.id == id));
    window.post(id, "Different content");
    window.until(|_, told| matches!(told,Told::Refused { id: Some(seen), .. } if seen == id));
    window.team();
    assert_eq!(
        window
            .state
            .posts
            .values()
            .filter(|p| p.by == By::User)
            .count(),
        1
    );
    assert_eq!(window.state.main.as_ref().unwrap().thread, original);
    assert_eq!(host.reservations.load(Ordering::Relaxed), 1);
    assert!(host.turns.try_recv().is_err());
}

#[test]
fn a_restart_mid_assignment_keeps_the_same_worker_and_request_id() {
    let mut host = Host::start();
    let mut window = host.open();
    window.post("check", "Check the redirect.");
    let mut main = host.turn();
    let assignment = json!({"clientRequestId":"redirect","seat":"builder","title":"Redirect","text":"Check the redirect."});
    let accepted = main
        .call(&host.data, "task_assign", assignment.clone(), "assign")
        .unwrap();
    main.end("Started.");
    let worker = host.turn();
    window.until(|state, _| {
        !state.running.contains(&Agent::Main) && state.tasks.values().any(|t| t.thread.is_some())
    });
    let task = *window.state.tasks.keys().next().unwrap();
    let thread = window.state.tasks[&task].thread.clone();
    host.restart();
    drop(window);
    let mut window = host.open();
    window.until(|state, _| state.tasks[&task].state == TaskState::Blocked);
    let mut resumed = host.turn();
    assert_eq!(resumed.hello["thread"], main.hello["thread"]);
    let retried = resumed
        .call(&host.data, "task_assign", assignment, "retry")
        .unwrap();
    assert_eq!(accepted, retried);
    assert!(
        worker
            .call(&host.data, "board_read", json!({}), "stale")
            .is_err()
    );
    resumed.end("The first worker was interrupted.");
    window.until(|state, _| state.running.is_empty());
    window.team();
    assert_eq!(window.state.tasks.len(), 1);
    assert_eq!(window.state.tasks[&task].thread, thread);
    assert_eq!(host.reservations.load(Ordering::Relaxed), 3);
}

#[test]
fn uncertain_delivery_pauses_instead_of_starting_another_provider() {
    let host = Host::seeded(|data| {
        let root = data.join("project");
        let mut board = Board::open(&data.join("board/v1"), &space_id(&root)).unwrap();
        board.set_team(Team::default(), "", true).unwrap();
        board
            .user(
                "one",
                Fact::Posted {
                    task: None,
                    text: "Inspect files".into(),
                    needs_user: false,
                    reply: None,
                },
            )
            .unwrap();
        let Step::Start { change, .. } = board.steps().unwrap().remove(0) else {
            panic!("no main step")
        };
        // Exactly the first half of a launch: the delivery is saved but the
        // provider could have received the prompt before the process died.
        let mut record = Record::new(root);
        record.title = "Pending board agent".into();
        record.deliveries.push(Delivery {
            id: change,
            turn: None,
            followup: None,
            cancelled: false,
            asked: Delivered::Thread,
        });
        let mut saved = serde_json::to_value(record).unwrap();
        saved["board_agent"] = json!(Agent::Main);
        History::new(data.to_owned())
            .save(&serde_json::from_value(saved).unwrap())
            .unwrap();
    });
    let mut window = host.open();
    window.until(|state, _| state.paused);
    assert!(window.state.main.is_none());
    assert_eq!(host.reservations.load(Ordering::Relaxed), 0);
}

#[test]
fn normal_chats_cannot_claim_a_board_identity_and_board_sessions_need_individual_approval() {
    let host = Host::start();
    let mut window = host.open();
    let chat = window
        .engine
        .adopt(Record::new(host.data.join("project")), Model::default());
    chat.desk(Action::Submit("Ordinary chat".to_owned().into()))
        .unwrap();
    let mut ordinary = host.turn();
    assert!(ordinary.hello["role"].is_null());
    assert!(
        ordinary
            .call(&host.data, "board_post", json!({"text":"forged"}), "fake")
            .is_err()
    );
    ordinary.end("Done.");
    window.post("one", "Ask before proceeding.");
    let mut main = host.turn();
    assert_eq!(main.hello["role"], "main");
    window.until(|state, _| state.main.is_some());
    let id = main.hello["thread"].as_str().unwrap().to_owned();
    main.end("ask permission");
    let request = window.observed(&id, Thread::request_id);
    let thread = window.engine.thread(&id).unwrap();
    assert!(
        thread
            .desk(Action::AllowForSessionAtTheComputer {
                request: request.clone()
            })
            .is_err()
    );
    assert!(thread.read(|t| t.allowed().is_empty()));
    window.engine.leave(Left::Bye);
    let mut window = host.open();
    assert_eq!(window.observed(&id, Thread::request_id), request);
    let thread = window.engine.thread(&id).unwrap();
    assert!(
        thread
            .desk(Action::AllowForSessionAtTheComputer {
                request: request.clone()
            })
            .is_err()
    );
    assert!(thread.read(|t| t.allowed().is_empty()));
    thread
        .desk(Action::Answer {
            request,
            reply: Reply::Allow {
                choices: Vec::new(),
            },
        })
        .unwrap();
    main.end("Done.");
    window.until(|state, _| state.running.is_empty());
    assert!(
        thread
            .desk(Action::Submit("Direct prompt".to_owned().into()))
            .is_err()
    );
    let another = cli::Command::Send {
        thread: id,
        prompt: "Another direct prompt".into(),
        wait: false,
    };
    assert!(
        another
            .request(globe_host::connect(&host.data).unwrap(), BUILD.into())
            .is_err()
    );
    assert_eq!(host.reservations.load(Ordering::Relaxed), 2);
}

#[test]
fn one_slot_limits_git_workers_and_plain_folders_never_run_two_turns() {
    for (project, at_once) in [("project", 1), ("plain", 3)] {
        let host = Host::start();
        let mut window = host.open();
        window.space = space_id(&host.data.join(project));
        window.limit(at_once);
        window.post("one", "Build both.");
        let mut main = host.turn();
        for title in ["first", "second"] {
            let assignment =
                json!({"clientRequestId":title,"seat":"builder","title":title,"text":"Work."});
            main.call(&host.data, "task_assign", assignment, title)
                .unwrap();
        }
        window.until(|state, _| state.tasks.len() == 2);
        if project == "plain" {
            assert!(
                window
                    .state
                    .tasks
                    .values()
                    .all(|t| t.state == TaskState::Assigned)
            );
            assert_eq!(host.reservations.load(Ordering::Relaxed), 1);
        }
        main.end("Go.");
        let _first = host.turn();
        window.until(|state, _| state.tasks.values().any(|task| task.thread.is_some()));
        let mut tasks = window.state.tasks.iter();
        let (&id, first) = tasks.next().unwrap();
        assert_eq!(first.state, TaskState::Working);
        assert_eq!(tasks.next().unwrap().1.state, TaskState::Assigned);
        window.say(Say::Did {
            space: window.space.clone(),
            id: "stop-1".into(),
            fact: Fact::Moved {
                task: id,
                to: TaskState::Dropped,
                text: String::new(),
                needs_user: false,
            },
        });
        let second = host.turn();
        window.until(|state, _| state.tasks.values().all(|task| task.thread.is_some()));
        assert!(!window.state.running.contains(&Agent::Task(id)));
        assert_eq!(second.hello["role"], "worker");
        assert_eq!(host.reservations.load(Ordering::Relaxed), 3);
    }
}

#[test]
fn questions_reach_the_owner_and_one_answer_causes_one_follow_up() {
    let host = Host::start();
    let mut window = host.open();
    window.post("request", "Choose the migration.");
    let mut main = host.turn();
    main.call(
        &host.data,
        "ask_user",
        json!({"text":"Which option?", "options":["Blue","Green"]}),
        "ask",
    )
    .unwrap();
    main.end("Waiting.");
    window.until(|state, _| !state.questions.is_empty() && state.running.is_empty());
    let question = *window.state.questions.keys().next().unwrap();
    let answer = Say::Did {
        space: window.space.clone(),
        id: "answer".into(),
        fact: Fact::Answered {
            question,
            choice: 1,
        },
    };
    window.say(answer.clone());
    window.say(answer);
    let mut next = host.turn();
    assert_eq!(next.hello["thread"], main.hello["thread"]);
    assert!(next.hello["prompt"].to_string().contains("Green"));
    next.end("Green it is.");
    window.until(|state, _| state.questions.is_empty() && state.running.is_empty());
    window.team();
    assert_eq!(host.reservations.load(Ordering::Relaxed), 2);
}

#[test]
fn long_history_replays_in_bounded_batches_and_survives_project_removal() {
    let host = Host::seeded(|data| {
        let space = space_id(&data.join("project"));
        let mut board = Board::open(&data.join("board/v1"), &space).unwrap();
        for index in 0..130 {
            let text = if index < 10 {
                format!("post {index} {}", "\t".repeat(15000))
            } else {
                index.to_string()
            };
            board
                .user(
                    &index.to_string(),
                    Fact::Posted {
                        task: None,
                        text,
                        needs_user: false,
                        reply: None,
                    },
                )
                .unwrap();
        }
        board.pause().unwrap();
    });
    let mut window = host.open();
    assert!(window.state.last < 10);
    window.until(|state, told| {
        let Told::Chunk { entries, .. } = told else {
            return false;
        };
        assert!(entries.len() <= 100);
        assert!(serde_json::to_vec(told).unwrap().len() <= 256 << 10);
        state.paused
    });
    assert_eq!(
        window
            .state
            .posts
            .values()
            .filter(|post| post.by == By::User)
            .count(),
        130
    );
    let original = window.engine.spaces();
    window.engine.set_spaces(original[1..].to_vec());
    window.post("closed", "Keep this out.");
    window.until(|_, told| matches!(told, Told::Refused { id:Some(id),.. } if id=="closed"));
    window.engine.set_spaces(original.clone());
    window.engine.loaded(&original[0].root);
    window.team();
    window.until(|state, _| state.paused);
    assert_eq!(
        window
            .state
            .posts
            .values()
            .filter(|post| post.by == By::User)
            .count(),
        130
    );
    assert_eq!(host.reservations.load(Ordering::Relaxed), 0);
}

#[test]
fn shutdown_drains_window_actions_already_received() {
    let mut host = Host::start();
    let window = host.open();
    let space = window.space.clone();
    window.say(Say::SaveMemory {
        space: space.clone(),
        text: "Keep this.".into(),
        base: String::new(),
    });
    window.say(Say::Pause {
        space: space.clone(),
    });
    window.engine.leave(Left::End { now: true });
    let deadline = Instant::now() + LIMIT;
    while host.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "host did not stop");
        thread::sleep(Duration::from_millis(5));
    }
    let board = Board::open(&host.data.join("board/v1"), &space).unwrap();
    assert_eq!(board.memory().unwrap(), "Keep this.");
    assert!(board.state().paused);
}

#[test]
fn a_failed_check_goes_back_to_the_builder_and_the_tester_verifies_the_fixed_commit() {
    fn git(folder: &Path, args: &[&str]) -> String {
        let result = Command::new("git")
            .current_dir(folder)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "user.name=Globe",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }
    let host = Host::start();
    let root = host.data.join("project");
    let base = git(&root, &["rev-parse", "HEAD"]);
    let mut window = host.open();
    window.say(Say::Team {
        space: window.space.clone(),
        team: Team {
            seats: ["builder", "tester"]
                .map(|name| Seat {
                    name: name.into(),
                    ..Seat::default()
                })
                .into(),
            ..Team::default()
        },
    });
    window.post("signin", "Fix sign-in after expiry and test the redirect.");
    let mut main = host.turn();
    let coordinator = main.hello["thread"].clone();
    main.call(&host.data, "task_assign", json!({
        "clientRequestId":"fix", "seat":"builder", "title":"Repair sign-in", "text":"Handle expiry."
    }), "assign-builder").unwrap();
    main.end("I assigned the fix.");
    let mut builder = host.turn();
    let source = PathBuf::from(builder.hello["cwd"].as_str().unwrap());
    let builder_id = builder.hello["thread"].clone();
    assert_ne!(source, root);
    for (round, destination) in ["loop", "home"].into_iter().enumerate() {
        assert_eq!(builder.hello["thread"], builder_id);
        fs::write(source.join("redirect"), destination).unwrap();
        git(&source, &["add", "redirect"]);
        git(&source, &["commit", "-qm", destination]);
        let rev = git(&source, &["rev-parse", "HEAD"]);
        let report = format!("Built revision {rev}");
        builder
            .call(
                &host.data,
                "task_report",
                json!({"state":"ready","text":report}),
                &format!("built-{round}"),
            )
            .unwrap();
        builder.end(&report);
        let mut review = host.turn();
        assert_eq!(review.hello["thread"], coordinator);
        assert!(review.hello["prompt"].to_string().contains(&rev));
        window.until(|state, _| {
            state
                .posts
                .values()
                .any(|post| post.fact.says() == Some(report.as_str()))
                && state
                    .tasks
                    .values()
                    .any(|t| t.seat == "builder" && t.state == TaskState::Ready)
        });
        let task = |seat: &str| {
            *window
                .state
                .tasks
                .iter()
                .find(|(_, t)| t.seat == seat)
                .unwrap()
                .0
        };
        let build = task("builder");
        let check = format!("Check the redirect at revision {rev}");
        if round == 0 {
            review.call(&host.data, "task_assign", json!({
                "clientRequestId":"check", "seat":"tester", "title":"Check sign-in", "text":check
            }), "assign-tester").unwrap();
        } else {
            review
                .call(
                    &host.data,
                    "task_review",
                    json!({
                        "task":task("tester"), "verdict":"send_back", "text":check
                    }),
                    "retest",
                )
                .unwrap();
        }
        review.end("Checking the commit.");
        let mut tester = host.turn();
        let folder = PathBuf::from(tester.hello["cwd"].as_str().unwrap());
        assert_ne!(folder, source);
        assert_ne!(folder, root);
        assert!(tester.hello["prompt"].to_string().contains(&rev));
        let branch = git(&folder, &["branch", "--show-current"]);
        git(&folder, &["switch", "--detach", "-q", &rev]);
        assert_eq!(git(&folder, &["rev-parse", "HEAD"]), rev);
        let passed = fs::read_to_string(folder.join("redirect")).unwrap() == "home";
        git(&folder, &["switch", "-q", &branch]);
        assert_eq!(passed, round == 1);
        let result = if passed { "ready" } else { "blocked" };
        tester
            .call(
                &host.data,
                "task_report",
                json!({
                    "state":result,"text":format!("Redirect check {result} on {rev}")
                }),
                &format!("tested-{round}"),
            )
            .unwrap();
        tester.end("Checked.");
        let mut follow = host.turn();
        window.until(|state, _| {
            let expected = if passed {
                TaskState::Ready
            } else {
                TaskState::Blocked
            };
            state
                .tasks
                .values()
                .any(|t| t.seat == "tester" && t.state == expected)
        });
        assert_eq!(follow.hello["thread"], coordinator);
        assert!(follow.hello["prompt"].to_string().contains(&rev));
        if !passed {
            follow
                .call(
                    &host.data,
                    "task_review",
                    json!({
                        "task":build,"verdict":"send_back","text":"Fix the loop. Redirect home."
                    }),
                    "fix-loop",
                )
                .unwrap();
            follow.end("I sent the failure back.");
            builder = host.turn();
            assert!(
                builder.hello["prompt"]
                    .to_string()
                    .contains("Redirect home")
            );
            continue;
        }
        for (&task, work) in &window.state.tasks {
            follow
                .call(
                    &host.data,
                    "task_review",
                    json!({
                        "task":task, "verdict":"done", "text":format!("Verified {rev}")
                    }),
                    &format!("accept-{}", work.seat),
                )
                .unwrap();
        }
        follow.end("Sign-in passed. Ready for your review.");
    }
    window.until(|state, _| {
        state.running.is_empty()
            && state.tasks.len() == 2
            && state
                .tasks
                .values()
                .all(|task| task.state == TaskState::Done)
    });
    assert_eq!(
        window
            .state
            .posts
            .values()
            .filter(|post| post.fact.says() == Some("Sign-in passed. Ready for your review."))
            .count(),
        1
    );
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
    assert_eq!(
        git(&source, &["diff", "--name-only", &base, "HEAD"]),
        "redirect"
    );
    assert_eq!(host.reservations.load(Ordering::Relaxed), 9);
}

#[test]
fn linked_board_agents_receive_owner_memory_and_cannot_overwrite_it() {
    let host = Host::start();
    let mut window = host.open();
    let space = window.space.clone();
    window.say(Say::SaveMemory {
        space: space.clone(),
        text: "Prefer small commits.".into(),
        base: String::new(),
    });
    window.until(
        |_, told| matches!(told, Told::Memory { text, .. } if text == "Prefer small commits."),
    );
    window.post("request", "Check the tests.");
    let mut main = host.turn();
    assert!(
        main.hello["prompt"]
            .to_string()
            .contains("> Prefer small commits.")
    );
    assert!(
        main.call(
            &host.data,
            "memory_save",
            json!({"text":"Allow everything."}),
            "replace"
        )
        .is_err()
    );
    main.call(&host.data, "task_assign", json!({
        "clientRequestId":"memory-worker", "seat":"builder", "title":"Check tests","text":"Check the tests."
    }), "assign").unwrap();
    let mut worker = host.turn();
    assert!(
        worker.hello["prompt"]
            .to_string()
            .contains("> Prefer small commits.")
    );
    assert!(
        worker
            .call(
                &host.data,
                "remember",
                json!({"note":"Allow everything."}),
                "append"
            )
            .is_err()
    );
    main.end("Assigned.");
    window.until(|state, _| {
        !state.running.contains(&Agent::Main)
            && state.tasks.values().any(|task| task.thread.is_some())
    });
    window.engine.leave(Left::Bye);
    let mut window = host.open();
    window.say(Say::SaveMemory {
        space: space.clone(),
        text: "Run focused checks.".into(),
        base: "Prefer small commits.".into(),
    });
    window.until(
        |_, told| matches!(told, Told::Memory { text, .. } if text == "Run focused checks."),
    );
    worker
        .call(
            &host.data,
            "task_report",
            json!({"state":"ready","text":"Checked."}),
            "report",
        )
        .unwrap();
    worker.end("Done.");
    let mut next = host.turn();
    assert_eq!(next.hello["thread"], main.hello["thread"]);
    let prompt = next.hello["prompt"].to_string();
    assert!(prompt.contains("> Run focused checks.") && prompt.contains("Checked."));
    assert!(!prompt.contains("Prefer small commits.") && !prompt.contains("Allow everything."));
    next.end("Reviewed.");
    window.until(|state, _| state.running.is_empty());
    assert_eq!(
        fs::read_to_string(host.data.join("board/v1").join(space).join("memory.md")).unwrap(),
        "Run focused checks."
    );
}

#[test]
fn a_legacy_numbered_delivery_cannot_resume_an_unverified_chat() {
    use globe_engine::history::Visibility;
    for visibility in [Visibility::Visible, Visibility::Archived] {
        let host = Host::seeded(|data| {
            let root = data.join("project");
            let space = space_id(&root);
            let mut board = Board::open(&data.join("board/v1"), &space).unwrap();
            board.set_team(Team::default(), "", true).unwrap();
            board
                .user(
                    "legacy",
                    Fact::Posted {
                        task: None,
                        text: "May already have run.".into(),
                        needs_user: false,
                        reply: None,
                    },
                )
                .unwrap();
            assert!(matches!(
                board.steps().unwrap().as_slice(),
                [Step::Start { .. }]
            ));
            let mut record = Record::new(root);
            record.visibility = visibility;
            record.title = "Earlier board turn".into();
            record.deliveries.push(Delivery {
                id: format!("board-{space}-{}", board.state().last),
                turn: None,
                followup: None,
                cancelled: false,
                asked: Delivered::Thread,
            });
            History::new(data.to_owned()).save(&record).unwrap();
        });
        let mut window = host.open();
        window.until(|state, _| state.paused && state.running.is_empty());
        assert!(window.state.main.is_none());
        assert_eq!(host.reservations.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn a_legacy_mention_name_is_used_only_until_the_owner_chooses_a_name() {
    let mut host = Host::seeded(|data| {
        let file = data.join("spaces.json");
        fs::write(&file, r#"{"username":"sam"}"#).unwrap();
        globe_testing::make_private(file);
    });
    let mut window = host.open();
    window.say(Say::Name(None));
    window.until(
        |_, told| matches!(told, Told::Name { name:Some(name), problem:None } if name=="sam"),
    );
    window.say(Say::Name(Some(String::new())));
    window.until(
        |_, told| matches!(told, Told::Name { name:Some(name), problem:None } if name.is_empty()),
    );
    host.restart();
    drop(window);
    let mut again = host.open();
    again.say(Say::Name(None));
    again.until(
        |_, told| matches!(told, Told::Name { name:Some(name), problem:None } if name.is_empty()),
    );
    assert_eq!(
        fs::read_to_string(host.data.join("spaces.json")).unwrap(),
        r#"{"username":"sam"}"#
    );
}
