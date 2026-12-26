//! A computer to try the phone app against, with invented threads and a fake
//! agent. It is a developer tool and not part of the app. It keeps everything
//! in a temporary folder and never opens what Globe saved.
//!
//! ```sh
//! cargo run -p globe-remote --example practice -- 8787
//! ```
//!
//! Then pair with the link it prints. A prompt that says "permission",
//! "question" or "slow" makes the reply do that. One that says "changes", in a
//! new thread, leaves a short, a large and a binary file in its worktree. An
//! Android emulator needs `adb reverse tcp:8787 tcp:8787` first.
//!
//! The engine runs this same program as its agent, in place of Claude Code.

#![allow(clippy::disallowed_methods)]

use async_io::{Timer, block_on};
use futures_lite::FutureExt;
use globe_engine::{
    accounts::Provider,
    archive::Worker,
    engine::{Engine, Space},
    history::Record,
    models::{Catalog, Entry, Group, Model, State},
};
use globe_remote::{Connections, Listener, Options};
use serde_json::{Value, json};
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, SystemTime},
};

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.iter().any(|a| a == "--input-format") {
        agent();
        return Ok(());
    }
    let port = arguments.first().map_or(Ok(8787), |port| port.parse())?;
    host(port)
}

fn opus() -> Model {
    Model {
        id: Some("opus".into()),
        ..Model::default()
    }
}

fn catalog() -> Catalog {
    let entry = |id: &str, name: &str| Entry {
        id: id.into(),
        name: name.into(),
        efforts: ["low", "medium", "high"].map(String::from).into(),
        level: Some("high".into()),
        resolved: id.into(),
        older: false,
    };
    let claude = Group {
        provider: Provider::Claude,
        backend: None,
        name: "Claude".into(),
        entries: vec![entry("opus", "Opus"), entry("sonnet", "Sonnet")],
        configured: Some("opus".into()),
        state: State::Ready,
        commands: Vec::new(),
    };
    let mut catalog = Catalog::loading();
    catalog.accept(Provider::Claude, Ok(vec![claude]));
    catalog.accept(Provider::Codex, Err("Not installed on this computer."));
    catalog
}

/// A project folder, with a Git repository so that new threads get worktrees.
fn project(folder: &Path, name: &str) -> Result<PathBuf, Box<dyn Error>> {
    let root = folder.join(name);
    fs::create_dir(&root)?;
    let settings = [
        "-c",
        "user.name=Globe",
        "-c",
        "user.email=a@example.invalid",
    ];
    for arguments in [
        &["init", "-q", "-b", "main"][..],
        &[
            "commit",
            "-q",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "Base",
        ],
    ] {
        let run = Command::new("git")
            .current_dir(&root)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(settings)
            .args(arguments)
            .status()?;
        if !run.success() {
            return Err("git failed".into());
        }
    }
    Ok(root.canonicalize()?)
}

/// A thread with this many exchanges behind it.
fn seed(engine: &Engine, project: &Path, title: &str, exchanges: usize) {
    let mut record = Record::new(project.to_owned());
    record.name_after(title);
    record.model = Some(opus());
    record.touch();
    for i in 1..=exchanges {
        record.session.import_exchange(
            format!("{title}, step {i}."),
            format!("Step {i} is done. It changed **one file**:\n\n```sh\ncargo test\n```"),
        );
    }
    engine.adopt(record, opus());
}

fn host(port: u16) -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let planes = project(folder.path(), "paper-planes")?;
    let tides = project(folder.path(), "tide-tables")?;
    let engine = Engine::new(Some(Worker::start(folder.path().join("support"))));
    engine.use_program(std::env::current_exe()?);
    engine.set_models(catalog());
    let space = |root: &PathBuf, name: &str, symbol: &str, colors| Space {
        root: root.clone(),
        name: name.into(),
        symbol: symbol.into(),
        colors,
        model: opus(),
        instructions: None,
    };
    engine.set_spaces(vec![
        space(&planes, "paper-planes", "PP", (0x00ff_af8c, 0x00bb_a6ff)),
        space(&tides, "tide-tables", "☾", (0x007d_f2d5, 0x0081_caff)),
    ]);
    seed(&engine, &planes, "Add a dark mode toggle", 2);
    // Long enough to load earlier turns.
    seed(&engine, &tides, "Chart the spring tides", 30);
    engine.loaded(&planes);
    engine.loaded(&tides);

    let options = Options {
        folder: folder.path().join("remote"),
        name: "Practice computer".into(),
        port,
        connections: Connections::default(),
        boards: None,
    };
    let listener = Listener::start(engine, options)?;
    let changes = listener.changes();
    loop {
        let offer = listener.new_code();
        let port = listener.port();
        println!(
            "pair with: http://127.0.0.1:{port}/pair#code={}",
            offer.code
        );
        // Until it is used, is tried too often or runs out.
        while listener.code().is_some() {
            let left = offer.ends.duration_since(SystemTime::now());
            let left = left.unwrap_or_default() + Duration::from_secs(1);
            block_on(
                async {
                    let _ = changes.recv().await;
                }
                .or(async {
                    Timer::after(left).await;
                }),
            );
        }
    }
}

/// The phone, or the person at the computer, pressed Stop.
struct Stopped;

/// One turn of the fake agent, written as Claude Code writes it.
struct Turn<'a> {
    heard: &'a Receiver<Value>,
    message: String,
    blocks: u64,
}

fn say(line: Value) {
    println!("{line}");
}

impl Turn<'_> {
    /// Waits this long, or until the host writes something.
    fn wait(&self, time: Duration) -> Result<Option<Value>, Stopped> {
        match self.heard.recv_timeout(time) {
            Ok(line) if line["type"] == "control_request" => {
                let response = json!({"subtype": "success", "request_id": line["request_id"]});
                say(json!({"type": "control_response", "response": response}));
                Err(Stopped)
            }
            Ok(line) => Ok(Some(line)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => std::process::exit(0),
        }
    }

    fn event(&self, event: Value) {
        say(json!({"type": "stream_event", "api_message_id": self.message, "event": event}));
    }

    /// The whole block, which ends it.
    fn whole(&self, content: Value) {
        let message = json!({"id": self.message, "content": [content]});
        say(json!({"type": "assistant", "message": message}));
    }

    fn start(&mut self, block: Value) -> u64 {
        let index = self.blocks;
        self.blocks += 1;
        self.event(json!({"type": "content_block_start", "index": index, "content_block": block}));
        index
    }

    /// Streams the text a word at a time.
    fn stream(&mut self, text: &str) -> Result<(), Stopped> {
        let index = self.start(json!({"type": "text"}));
        for word in text.split_inclusive(' ') {
            self.wait(Duration::from_millis(60))?;
            let delta = json!({"type": "text_delta", "text": word});
            self.event(json!({"type": "content_block_delta", "index": index, "delta": delta}));
        }
        self.whole(json!({"type": "text", "text": text}));
        Ok(())
    }

    /// Calls a tool that needs an answer. Returns the call's id and the answer.
    fn ask(&mut self, tool: &str, input: Value) -> Result<(String, Value), Stopped> {
        let call = format!("{}-{}", self.message, self.blocks);
        self.start(json!({"type": "tool_use", "id": call, "name": tool}));
        self.whole(json!({"type": "tool_use", "id": call, "name": tool, "input": input}));
        let mut request = json!({"subtype": "can_use_tool", "tool_name": tool,
                                 "input": input, "tool_use_id": call});
        if let Some(description) = input["description"].as_str() {
            request["description"] = description.into();
        }
        say(json!({"type": "control_request", "request_id": call, "request": request}));
        loop {
            if let Some(line) = self.wait(Duration::from_secs(3600))?
                && line["type"] == "control_response"
            {
                return Ok((call, line["response"]["response"].clone()));
            }
        }
    }

    fn output(&self, call: &str, text: &str, is_error: bool) {
        let result = json!({"type": "tool_result", "tool_use_id": call,
                            "content": text, "is_error": is_error});
        say(json!({"type": "user", "message": {"content": [result]}}));
    }

    fn reply(&mut self, prompt: &str) -> Result<(), Stopped> {
        let asked = prompt.to_lowercase();
        if asked.contains("permission") {
            self.stream("I need to run the tests first.")?;
            let input =
                json!({"command": "cargo test --workspace", "description": "Run the tests"});
            let (call, answer) = self.ask("Bash", input)?;
            if answer["behavior"] == "allow" {
                self.output(&call, "test result: ok. 12 passed", false);
                return self.stream("All 12 tests pass.");
            }
            let why = answer["message"].as_str().unwrap_or("No.");
            self.output(&call, why, true);
            self.stream("I did not run them.")
        } else if asked.contains("question") {
            let input = json!({"questions": [
                {"question": "Which color should the toggle use?", "header": "Color",
                 "multiSelect": false, "options": [
                    {"label": "Coral", "description": "Matches the first space"},
                    {"label": "Iris"}]},
                {"question": "Where should it appear?", "multiSelect": true, "options": [
                    {"label": "Settings"}, {"label": "Toolbar"}, {"label": "Command bar"}]},
            ]});
            let (call, answer) = self.ask("AskUserQuestion", input)?;
            self.output(&call, "Answered.", false);
            let chosen = &answer["updatedInput"]["answers"];
            self.stream(&format!("You chose {chosen}."))
        } else if asked.contains("changes") {
            let write = |name, bytes: Vec<u8>| drop(fs::write(name, bytes));
            write("notes.md", b"# Paper planes\n\nFold twice.\n".into());
            let line = "One more line of a long file.\n";
            write("large.txt", line.repeat(60_000).into());
            write("icon.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".into());
            self.stream("I changed three files.")
        } else if asked.contains("slow") {
            self.stream(&"Still working on it. Press Stop when you have seen enough. ".repeat(40))
        } else {
            self.stream(
                "I read the file and made a small change: one function and one test. \
                 Nothing you have saved is rewritten.\n\n```sh\ncargo test\n```\n\n\
                 - The test passes.\n- Nothing else changed.",
            )
        }
    }
}

/// Answers each prompt it reads, until the host closes it.
fn agent() {
    let (sender, heard) = mpsc::channel::<Value>();
    thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if let Ok(line) = serde_json::from_str(&line)
                && sender.send(line).is_err()
            {
                break;
            }
        }
    });
    let mut turns = 0;
    while let Ok(line) = heard.recv() {
        if line["type"] != "user" {
            continue;
        }
        turns += 1;
        let cwd = std::env::current_dir().unwrap_or_default();
        say(
            json!({"type": "system", "subtype": "init", "session_id": "practice",
                   "model": "claude-opus", "cwd": cwd}),
        );
        let mut turn = Turn {
            heard: &heard,
            // Unlike any from an earlier run of the agent.
            message: format!("message-{}-{turns}", std::process::id()),
            blocks: 0,
        };
        let prompt = line["message"]["content"].as_str().unwrap_or_default();
        say(match turn.reply(prompt) {
            Ok(()) => json!({"type": "result", "subtype": "success", "is_error": false}),
            Err(Stopped) => json!({"type": "result", "subtype": "error_during_execution",
                                   "is_error": true, "terminal_reason": "aborted_streaming"}),
        });
    }
}
