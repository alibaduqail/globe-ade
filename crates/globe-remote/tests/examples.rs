//! Every example exchange, against the real host. A Claude that says what the
//! test tells it stands behind it. The two have to leave a phone holding the
//! same thing at every step. Ids and times are the host's own, and it may put
//! changes into more or fewer messages than the example does.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use common::{Computer, Keys, Phone, Watched, git};
use globe_core::{
    runtime::{Permissions, Update},
    session::{Command, Event, Outcome},
};
use globe_engine::{
    accounts::Provider,
    engine::{Space, ThreadHandle},
    history::Record,
    models::{Catalog, Entry, Group, Model, State},
    thread::Action,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// Says what is put in its inbox, one numbered file after the other. Each
/// process takes the next inbox.
/// Every loop ends once the test's folder or its program is gone, or the script would
/// outlive them.
const PUPPET: &str = r#"#!/bin/sh
i=1
while [ -d "@DIR@" ] && ! mkdir "@DIR@/agent-$i" 2>/dev/null; do i=$((i+1)); done
inbox="@DIR@/agent-$i"
exec 3<&0
(while IFS= read -r line <&3; do
  case "$line" in *'"type":"user"'*) printf '%s\n' '@INIT@' ;; esac
  printf '%s\n' "$line" >> "$inbox/received"
done) &
while [ -d "$inbox" ] && ! grep -qs '"type":"user"' "$inbox/received"; do kill -0 $PPID || exit 1; sleep 0.01; done
n=1
while [ -d "$inbox" ] && kill -0 $PPID; do
  if [ -f "$inbox/$n" ]; then cat "$inbox/$n"; n=$((n+1)); else sleep 0.01; fi
done
"#;

/// What Claude writes, line by line.
mod claude {
    use serde_json::{Value, json};

    pub fn init() -> Value {
        json!({"type": "system", "subtype": "init", "session_id": "session-1",
               "model": "claude-opus", "cwd": "/"})
    }

    fn event(event: Value) -> Value {
        json!({"type": "stream_event", "api_message_id": "message-1", "event": event})
    }

    pub fn start(index: u64, block: Value) -> Value {
        event(json!({"type": "content_block_start", "index": index, "content_block": block}))
    }

    pub fn delta(index: u64, delta: Value) -> Value {
        event(json!({"type": "content_block_delta", "index": index, "delta": delta}))
    }

    pub fn text(index: u64, text: &str) -> Value {
        delta(index, json!({"type": "text_delta", "text": text}))
    }

    /// The whole block, which ends it.
    pub fn whole(content: Value) -> Value {
        json!({"type": "assistant", "message": {"id": "message-1", "content": [content]}})
    }

    /// A tool call, whole.
    pub fn call(index: u64, name: &str, input: &Value) -> [Value; 2] {
        let id = format!("call-{index}");
        [
            start(index, json!({"type": "tool_use", "id": id, "name": name})),
            whole(json!({"type": "tool_use", "id": id, "name": name, "input": input})),
        ]
    }

    pub fn output(index: u64, output: &str, is_error: bool) -> Value {
        let result = json!({"type": "tool_result", "tool_use_id": format!("call-{index}"),
                            "content": output, "is_error": is_error});
        json!({"type": "user", "message": {"content": [result]}})
    }

    pub fn ask(id: &str, index: u64, tool: &str, input: &Value, description: &str) -> Value {
        let mut request = json!({"subtype": "can_use_tool", "tool_name": tool,
                                 "input": input, "tool_use_id": format!("call-{index}")});
        if !description.is_empty() {
            request["description"] = description.into();
        }
        json!({"type": "control_request", "request_id": id, "request": request})
    }

    pub fn result() -> Value {
        json!({"type": "result", "subtype": "success", "is_error": false})
    }

    pub fn interrupted() -> Value {
        json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
               "terminal_reason": "aborted_streaming"})
    }
}

fn opus() -> Model {
    Model {
        id: Some("opus".into()),
        ..Model::default()
    }
}

fn space(root: PathBuf, name: &str, symbol: &str, colors: (u32, u32), model: Model) -> Space {
    Space {
        root,
        name: name.into(),
        symbol: symbol.into(),
        colors,
        model,
        instructions: None,
    }
}

fn example(name: &str) -> Vec<(bool, Value)> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/remote-protocol");
    let text = fs::read_to_string(folder.join(format!("{name}.jsonl"))).unwrap();
    text.lines()
        .map(|line| {
            let mut line: Value = serde_json::from_str(line).unwrap();
            (line["from"] == "app", line["message"].take())
        })
        .collect()
}

/// Renames every string that is a key of `names`.
fn rename(value: &mut Value, names: &[(String, String)]) {
    match value {
        Value::String(text) => {
            if let Some((_, new)) = names.iter().find(|(old, _)| old == text) {
                text.clone_from(new);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(|v| rename(v, names)),
        Value::Object(fields) => fields.values_mut().for_each(|v| rename(v, names)),
        _ => {}
    }
}

/// Items by the order they are in, since their ids are the host's own.
fn renumber(turns: &mut Value) {
    let mut number = 0;
    for turn in turns.as_array_mut().into_iter().flatten() {
        for item in turn["items"].as_array_mut().into_iter().flatten() {
            number += 1;
            item["id"] = number.into();
        }
    }
}

/// An entry of the list, without what only the host can know.
fn entry(mut thread: Value) -> Value {
    thread["active_ms"] = 0.into();
    thread.as_object_mut().unwrap().remove("branch");
    thread
}

/// What one connection's messages leave a phone holding.
#[derive(Default, Clone)]
struct Held {
    /// By watch: spaces and threads by id.
    lists: BTreeMap<String, BTreeMap<String, Value>>,
    threads: BTreeMap<String, Watched>,
}

impl Held {
    fn hear(&mut self, message: &Value) {
        let watch = message["watch"].as_str().unwrap_or_default().to_owned();
        let kind = message["type"].as_str().unwrap();
        let key = |kind: &str, id: &Value| format!("{kind} {}", id.as_str().unwrap());
        match kind {
            "list" => {
                let list = self.lists.entry(watch).or_default();
                list.clear();
                for space in message["spaces"].as_array().unwrap() {
                    list.insert(key("space", &space["id"]), space.clone());
                }
                for thread in message["threads"].as_array().unwrap() {
                    list.insert(key("thread", &thread["id"]), entry(thread.clone()));
                }
            }
            "put_space" | "put_thread" | "remove_space" | "remove_thread" => {
                let list = self.lists.get_mut(&watch).expect("a list");
                let space = &message["space"];
                let thread = &message["thread"];
                match kind {
                    "put_space" => list.insert(key("space", &space["id"]), space.clone()),
                    "put_thread" => {
                        list.insert(key("thread", &thread["id"]), entry(thread.clone()))
                    }
                    "remove_space" => list.remove(&key("space", space)),
                    _ => list.remove(&key("thread", thread)),
                };
            }
            _ => self.threads.entry(watch).or_default().apply(message),
        }
    }

    /// What can be compared.
    fn view(&self) -> Value {
        let threads: BTreeMap<_, _> = self
            .threads
            .iter()
            .map(|(watch, held)| {
                let mut turns = Value::from(held.turns.clone());
                renumber(&mut turns);
                let view = json!({
                    "turns": turns,
                    "status": held.status,
                    "earlier": held.earlier,
                    "first": held.kinds.first(),
                });
                (watch, view)
            })
            .collect();
        json!({"lists": self.lists, "threads": threads})
    }
}

struct Replay {
    name: &'static str,
    lines: Vec<(bool, Value)>,
    /// How many lines are done.
    at: usize,
    computer: Computer,
    keys: Keys,
    phone: Option<Phone>,
    /// The example's words and the host's own for the same things.
    names: Vec<(String, String)>,
    wanted: Held,
    real: Held,
    /// The host's own messages, kept for the cursor to come back with.
    cursor: Value,
    agents: BTreeMap<usize, usize>,
}

impl Replay {
    /// A computer with one space and a paired phone.
    fn new(name: &'static str) -> Self {
        let computer = Computer::new(&PUPPET.replace("@INIT@", &claude::init().to_string()));
        let root = computer.project();
        let colors = (0x00ff_af8c, 0x00bb_a6ff);
        computer
            .engine
            .set_spaces(vec![space(root, "paper-planes", "PP", colors, opus())]);
        let (_, keys) = computer.pair();
        let names = vec![
            ("space-1".into(), computer.space()),
            ("device-1".into(), keys.device.clone()),
            ("example-device-key-not-real".into(), keys.key.clone()),
        ];
        Self {
            name,
            lines: example(name),
            at: 0,
            computer,
            keys,
            phone: None,
            names,
            wanted: Held::default(),
            real: Held::default(),
            cursor: Value::Null,
            agents: BTreeMap::new(),
        }
    }

    fn known_as(&mut self, example: &str, real: &str) {
        self.names.push((example.into(), real.into()));
    }

    /// A thread with these prompts and replies behind it.
    fn thread(
        &mut self,
        name: &str,
        title: &str,
        exchanges: &[(&str, &str)],
        model: Model,
    ) -> ThreadHandle {
        let mut record = Record::new(self.computer.project());
        record.effort = Some(match model.id.as_deref() {
            Some("sonnet") => "medium".into(),
            _ => "high".into(),
        });
        record.model = Some(model);
        for (prompt, reply) in exchanges {
            record
                .session
                .import_exchange((*prompt).into(), (*reply).into());
        }
        record.name_after(title);
        let thread = self.computer.engine.adopt(record, opus());
        self.known_as(name, thread.id());
        thread
    }

    /// `thread-1`, with one exchange behind it.
    fn asked(&mut self) -> ThreadHandle {
        let exchange = ("Where is the theme set?", "The theme is set in `theme.rs`.");
        self.thread("thread-1", exchange.0, &[exchange], opus())
    }

    /// Sends a prompt from the computer and has the agent say this much.
    fn start(&mut self, thread: &ThreadHandle, prompt: &str, agent: usize, says: &[Value]) {
        let catalog = self.computer.engine.models();
        let turns = || thread.read(|t| t.record().session.turns().len());
        let before = turns();
        thread.desk_with(|t| t.submit(&catalog, prompt)).unwrap();
        self.say(agent, says);
        // Until then every turn is over, which looks like the end of this one.
        while turns() == before {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Has the agent that started `agent`th write these lines.
    fn say(&mut self, agent: usize, lines: &[Value]) {
        let inbox = self
            .computer
            .folder()
            .with_file_name(format!("agent-{agent}"));
        while !inbox.is_dir() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let number = self.agents.entry(agent).or_default();
        *number += 1;
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let draft = inbox.join("draft");
        fs::write(&draft, text).unwrap();
        fs::rename(draft, inbox.join(number.to_string())).unwrap();
    }

    fn phone(&mut self) -> &mut Phone {
        self.phone.as_mut().expect("a connection")
    }

    /// Takes the next message of the host into what the phone holds.
    fn take(&mut self, mut message: Value) {
        if let Some(cursor) = message.get("cursor") {
            self.cursor = cursor.clone();
        }
        // A thread the list tells of before the reply that names it.
        if message["type"] == "put_thread" {
            let id = message["thread"]["id"].as_str().unwrap().to_owned();
            if !self.names.iter().any(|(_, real)| *real == id) {
                self.known_as("thread-4", &id);
            }
        }
        // Queued prompts are numbered as they show up.
        let prompts = message["status"]["queue"]["prompts"].as_array().cloned();
        for next in prompts.into_iter().flatten() {
            let entry = next["entry"].as_str().expect("a name").to_owned();
            if !self.names.iter().any(|(_, real)| *real == entry) {
                let entries = |(old, _): &&(String, String)| old.starts_with("entry-");
                let number = self.names.iter().filter(entries).count() + 1;
                self.known_as(&format!("entry-{number}"), &entry);
            }
        }
        let back: Vec<_> = self
            .names
            .iter()
            .map(|(example, real)| (real.clone(), example.clone()))
            .collect();
        rename(&mut message, &back);
        assert!(message.get("watch").is_some(), "{}: {message}", self.name);
        self.real.hear(&message);
    }

    /// Reads until the phone holds what the example's phone holds.
    fn sync(&mut self) {
        while self.phone.is_some() && self.real.view() != self.wanted.view() {
            let Some(message) = self.phone().heard(Duration::from_secs(10)) else {
                panic!(
                    "{} before line {}: the example's phone holds\n{:#}\nand the real one\n{:#}",
                    self.name,
                    self.at,
                    self.wanted.view(),
                    self.real.view()
                );
            };
            self.take(message);
        }
    }

    /// The next reply or connection error from the host, in the example's words.
    fn answer(&mut self, id: Option<&str>) -> Value {
        loop {
            let mut message = self.phone().next();
            let wanted = match id {
                Some(id) => message["type"] == "reply" && message["id"] == id,
                None => message["type"] == "error",
            };
            if !wanted {
                self.take(message);
                continue;
            }
            if let Some(started) = message["result"]["thread"].as_str() {
                let started = started.to_owned();
                self.known_as("thread-4", &started);
            }
            if message["result"]["kind"] == "paired" {
                let paired = message["result"].clone();
                self.names
                    .retain(|(old, _)| old != "device-1" && !old.starts_with("example"));
                self.known_as("device-1", paired["device"].as_str().unwrap());
                self.known_as(
                    "example-device-key-not-real",
                    paired["key"].as_str().unwrap(),
                );
            }
            let back: Vec<_> = self
                .names
                .iter()
                .map(|(example, real)| (real.clone(), example.clone()))
                .collect();
            rename(&mut message, &back);
            return message;
        }
    }

    /// Plays the lines before line `end`.
    fn to(&mut self, end: usize) {
        while self.at < end {
            let (app, mut message) = self.lines[self.at].clone();
            let at = format!("{} line {}", self.name, self.at);
            if app {
                self.sync();
                let mut names = self.names.clone();
                // The example's first code is the right one, where it has one.
                if let Some(offer) = self.computer.listener().code()
                    && self.name == "pair"
                {
                    names.push(("ABCD2345EFGH".into(), offer.code));
                }
                rename(&mut message, &names);
                if message.get("after").is_some() {
                    message["after"] = self.cursor.clone();
                }
                // A watch that resumes adds to what the phone held before.
                if message["op"] == "watch_thread" && message.get("after").is_some() {
                    let id = message["id"].as_str().unwrap();
                    let held = |held: &Held| {
                        let mut watched = held.threads.values().next().cloned().unwrap();
                        watched.kinds.clear();
                        watched.status = Value::Null;
                        watched
                    };
                    let (wanted, real) = (held(&self.wanted), held(&self.real));
                    self.wanted.threads = [(id.to_owned(), wanted)].into();
                    self.real.threads = [(id.to_owned(), real)].into();
                }
                if message["op"] == "unwatch" {
                    self.wanted.lists.clear();
                    self.real.lists.clear();
                }
                self.phone().send_text(message.to_string());
            } else {
                match message["type"].as_str().unwrap() {
                    "hello" => {
                        let phone = self.computer.connect();
                        for field in ["protocol", "features"] {
                            assert_eq!(phone.hello[field], message[field], "{at}");
                        }
                        self.phone = Some(phone);
                        // Kept until a resumed watch takes it over.
                        self.wanted.lists.clear();
                        self.real.lists.clear();
                        let resumes = self.lines[self.at..]
                            .iter()
                            .any(|(_, m)| m.get("after").is_some());
                        if !resumes {
                            self.wanted.threads.clear();
                            self.real.threads.clear();
                        }
                    }
                    "reply" => {
                        let id = message["id"].as_str().unwrap().to_owned();
                        let mut real = self.answer(Some(&id));
                        for side in [&mut real, &mut message] {
                            renumber(&mut side["result"]["turns"]);
                        }
                        assert_eq!(real, message, "{at}");
                    }
                    "error" => assert_eq!(self.answer(None), message, "{at}"),
                    _ => self.wanted.hear(&message),
                }
            }
            self.at += 1;
        }
        self.sync();
    }

    fn finish(mut self) {
        let end = self.lines.len();
        self.to(end);
    }

    fn engine_knows(&self, change: &str) {
        while self.computer.engine.outcome(change).is_none() {
            std::thread::yield_now();
        }
    }
}

const RUN_TESTS: &str = "Run the tests and fix what fails.";

fn tests_input() -> Value {
    json!({"command": "cargo test", "description": "Run the tests"})
}

/// Waits for the agent's request, which a new watch starts with.
fn asking(thread: &ThreadHandle) {
    while thread.read(|thread| thread.record().session.requests().is_empty()) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `thread-1` with its agent waiting to be allowed to run the tests.
fn waiting_for_permission(name: &'static str) -> Replay {
    let mut replay = Replay::new(name);
    let thread = replay.asked();
    let [start, whole] = claude::call(0, "Bash", &tests_input());
    let ask = claude::ask("request-1", 0, "Bash", &tests_input(), "Run the tests");
    replay.start(&thread, RUN_TESTS, 1, &[start, whole, ask]);
    asking(&thread);
    replay
}

/// `thread-1` with its agent part way through a reply.
fn replying(name: &'static str, so_far: &str) -> Replay {
    let mut replay = Replay::new(name);
    let thread = replay.asked();
    let block = claude::start(0, json!({"type": "text"}));
    replay.start(&thread, RUN_TESTS, 1, &[block, claude::text(0, so_far)]);
    replay
}

#[test]
fn sign_in() {
    Replay::new("sign-in").finish();
}

#[test]
fn version_mismatch() {
    Replay::new("version-mismatch").finish();
}

#[test]
fn unpair() {
    Replay::new("unpair").finish();
}

#[test]
fn pair() {
    let mut replay = Replay::new("pair");
    let title = "Add a dark mode toggle";
    let thread = replay.thread("thread-1", title, &[], opus());
    let reply = claude::whole(json!({"type": "text", "text": "Done."}));
    let says = [reply, claude::result()];
    replay.start(&thread, "Add a dark mode toggle", 1, &says);
    common::finish(&thread);
    replay.computer.listener().new_code();
    replay.finish();
}

#[test]
fn pair_wrong_code() {
    let mut replay = Replay::new("pair-wrong-code");
    replay.computer.listener().new_code();
    replay.to(3);
    // The example leaves out the tries between its two.
    let mut other = replay.computer.connect();
    for _ in 0..3 {
        let fields = json!({"protocol": 1, "code": "222222222222", "name": "Test phone"});
        other.refused("pair", fields);
    }
    replay.finish();
}

#[test]
fn thread_list() {
    let mut replay = Replay::new("thread-list");
    let engine = replay.computer.engine.clone();
    let tides = replay.computer.project().with_file_name("tides");
    fs::create_dir(&tides).unwrap();
    let codex = Model {
        provider: Provider::Codex,
        id: Some("gpt-codex".into()),
        backend: None,
    };
    let spaces = |name: &str| {
        let colors = (0x00ff_af8c, 0x00bb_a6ff);
        let planes = replay.computer.project();
        vec![
            space(planes, "paper-planes", "PP", colors, opus()),
            space(
                tides.clone(),
                name,
                "☾",
                (0x007d_f2d5, 0x0081_caff),
                codex.clone(),
            ),
        ]
    };
    let (both, renamed) = (spaces("tide-tables"), spaces("tides"));
    engine.set_spaces(both.clone());
    engine.loaded(&tides);
    replay.known_as("space-2", &both[1].id());

    let mut sketch = Record::new(replay.computer.project());
    sketch.name_after("Old sketch");
    sketch.settled = true;
    sketch
        .session
        .apply(Event::Sent(Command::Prompt("Old sketch".into())));
    sketch.session.apply(Event::TurnFinished {
        outcome: Outcome::Interrupted,
    });
    let sketch = engine.adopt(sketch, opus());
    replay.known_as("thread-3", sketch.id());

    let title = "Add a dark mode toggle";
    let toggle = replay.thread("thread-1", title, &[], opus());
    let reply = claude::whole(json!({"type": "text", "text": "Done."}));
    let says = [reply, claude::result()];
    replay.start(&toggle, "Add a dark mode toggle", 1, &says);
    common::finish(&toggle);

    let mut chart = Record::new(tides.clone());
    chart.model = Some(opus());
    let chart = engine.adopt(chart, opus());
    replay.known_as("thread-2", chart.id());
    let [start, whole] = claude::call(0, "Bash", &tests_input());
    replay.start(&chart, "Chart the spring tides", 2, &[start, whole]);

    replay.to(6);
    let ask = claude::ask("request-1", 0, "Bash", &tests_input(), "Run the tests");
    replay.say(2, &[ask]);
    replay.to(10);
    engine.set_spaces(renamed.clone());
    replay.to(11);
    sketch.close();
    replay.to(12);
    chart.close();
    replay.to(13);
    engine.set_spaces(renamed[..1].to_vec());
    replay.finish();
}

#[test]
fn stream_reply() {
    let mut replay = Replay::new("stream-reply");
    replay.asked();
    replay.to(11);
    let thinking = "The toggle belongs in settings.";
    replay.say(
        1,
        &[
            claude::start(0, json!({"type": "thinking"})),
            claude::delta(0, json!({"type": "thinking_delta", "thinking": thinking})),
        ],
    );
    replay.to(12);
    replay.say(
        1,
        &[
            claude::whole(json!({"type": "thinking", "thinking": thinking})),
            claude::start(1, json!({"type": "text"})),
            claude::text(1, "I'll add "),
            claude::text(1, "the toggle "),
        ],
    );
    replay.to(13);
    let text = "I'll add the toggle to the settings page.";
    replay.say(
        1,
        &[
            claude::text(1, "to the settings page."),
            claude::whole(json!({"type": "text", "text": text})),
        ],
    );
    replay.to(14);
    let input = json!({"file_path": "settings.rs"});
    replay.say(1, &claude::call(2, "Edit files", &input));
    replay.to(15);
    replay.say(1, &[claude::output(2, "Added 12 lines.", false)]);
    replay.to(16);
    replay.say(1, &[claude::result()]);
    replay.finish();
}

#[test]
fn permission_allowed() {
    let mut replay = waiting_for_permission("permission-allowed");
    replay.to(11);
    let passed = claude::output(0, "test result: ok. 12 passed", false);
    replay.say(1, &[passed]);
    replay.finish();
}

#[test]
fn allowed_for_session() {
    let mut replay = Replay::new("allowed-for-session");
    let thread = replay.asked();
    let [start, whole] = claude::call(0, "Bash", &tests_input());
    let mut ask = claude::ask("request-1", 0, "Bash", &tests_input(), "Run the tests");
    ask["request"]["permission_suggestions"] = json!([{"type": "addRules", "behavior": "allow",
        "destination": "localSettings", "rules": [{"toolName": "Bash", "ruleContent": "cargo test"}]}]);
    replay.start(&thread, RUN_TESTS, 1, &[start, whole, ask]);
    asking(&thread);
    replay.to(8);
    // The person at the computer allows the tests for the session. The phone
    // was never told that this was on offer.
    let request = globe_core::session::RequestId::new("request-1");
    let allow = Action::AllowForSessionAtTheComputer { request };
    thread.desk(allow).unwrap();
    replay.to(9);
    let passed = claude::output(0, "test result: ok. 12 passed", false);
    replay.say(1, &[passed]);
    replay.finish();
}

#[test]
fn permission_denied() {
    let mut replay = waiting_for_permission("permission-denied");
    replay.to(11);
    let declined = claude::output(0, "The user declined this request.", true);
    replay.say(1, &[declined]);
    replay.finish();
}

#[test]
fn permission_closed() {
    let mut replay = waiting_for_permission("permission-closed");
    replay.to(8);
    // The person at the computer answers first.
    let engine = &replay.computer.engine;
    let thread = replay.names.last().unwrap().1.clone();
    let request = globe_core::session::RequestId::new("request-1");
    let allow = globe_engine::engine::Answer::Allow;
    let answered = engine.answer("desk", &thread, &request, allow);
    answered.recv_blocking().unwrap().unwrap();
    replay.finish();
}

#[test]
fn question_answered() {
    let mut replay = Replay::new("question-answered");
    let thread = replay.asked();
    let input = json!({"questions": [
        {"question": "Which color should the toggle use?", "header": "Color", "multiSelect": false,
         "options": [{"label": "Blue", "description": "Matches the links"}, {"label": "Green"}]},
        {"question": "Where should it appear?", "multiSelect": true,
         "options": [{"label": "Settings"}, {"label": "Toolbar"}]},
    ]});
    let [start, whole] = claude::call(0, "AskUserQuestion", &input);
    let ask = claude::ask("request-2", 0, "AskUserQuestion", &input, "");
    replay.start(&thread, "Add the toggle.", 1, &[start, whole, ask]);
    asking(&thread);
    replay.to(11);
    replay.say(1, &[claude::output(0, "Answered.", false)]);
    replay.finish();
}

#[test]
fn stop() {
    let mut replay = replying("stop", "Rewriting every file");
    replay.to(11);
    replay.say(1, &[claude::interrupted()]);
    replay.finish();
}

#[test]
fn permissions_changed() {
    let mut replay = Replay::new("permissions-changed");
    let thread = replay.asked();
    let choose = |mode| {
        let chosen = thread.desk(Action::ChangePermissionsAtTheComputer(mode));
        chosen.unwrap();
    };
    choose(Permissions::Bypass);
    let block = claude::start(0, json!({"type": "text"}));
    let so_far = claude::text(0, "Running the tests.");
    replay.start(&thread, RUN_TESTS, 1, &[block, so_far]);
    replay.to(7);
    // The person at the computer chooses Manual while the reply runs.
    choose(Permissions::Manual);
    replay.finish();
}

#[test]
fn prompt_queued() {
    let mut replay = replying("prompt-queued", "Running the tests.");
    replay.to(10);
    let said = claude::whole(json!({"type": "text", "text": "Running the tests."}));
    replay.say(1, &[said, claude::result()]);
    replay.finish();
}

#[test]
fn organize() {
    let mut replay = Replay::new("organize");
    replay.asked();
    replay.finish();
}

#[test]
fn changes() {
    let mut replay = Replay::new("changes");
    let project = replay.computer.project();
    let write = |root: &Path, file: &str, bytes: &[u8]| {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    };
    let light = b"pub fn theme() -> Theme {\n    Theme::Light\n}\n";
    write(&project, "src/theme.rs", light);
    let old = b"pub const DARK: bool = false;\n";
    write(&project, "src/old_theme.rs", old);
    git(&project, &["init", "-b", "main"]);
    git(&project, &["add", "."]);
    git(&project, &["commit", "-m", "Base"]);
    let (thread, root) = replay.computer.branched(Record::new(project));
    replay.known_as("thread-1", thread.id());
    write(&root, "src/toggle.rs", b"pub struct Toggle;\n");
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "Add a toggle"]);
    git(&root, &["rm", "src/old_theme.rs"]);
    let saved = b"pub fn theme() -> Theme {\n    saved_theme().unwrap_or(Theme::Light)\n}\n";
    write(&root, "src/theme.rs", saved);
    let notes = b"# Theme\n\nThe toggle saves what you pick.\n";
    write(&root, "docs/theme.md", notes);
    let icon = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    write(&root, "icons/moon.png", icon);
    replay.finish();
}

#[test]
fn paused_queue() {
    let mut replay = replying("paused-queue", "Running the tests.");
    let id = replay.names.last().unwrap().1.clone();
    let thread = replay.computer.engine.thread(&id).unwrap();
    let streaming = |thread: &ThreadHandle| {
        thread.read(|t| t.record().session.turns().last().unwrap().items.len() == 1)
    };
    while !streaming(&thread) {
        thread.wake().recv_blocking().unwrap();
    }
    for next in ["Then update the docs.", "And tidy the changelog."] {
        thread.desk(Action::Enqueue(next.into())).unwrap();
    }
    thread.desk(Action::Stop).unwrap();
    replay.say(1, &[claude::interrupted()]);
    common::finish(&thread);
    replay.finish();
}

#[test]
fn start_fresh() {
    let mut replay = Replay::new("start-fresh");
    let thread = replay.asked();
    let said = claude::whole(json!({"type": "text", "text": "All tests pass."}));
    replay.start(&thread, RUN_TESTS, 1, &[said, claude::result()]);
    common::finish(&thread);
    thread.feed([Update::Event(Event::ResumeFailed)]);
    replay.finish();
}

#[test]
fn reconnect_changes() {
    let mut replay = replying("reconnect-changes", "Two tests ");
    replay.to(7);
    replay.phone = None;
    let text = "Two tests failed. I fixed both.";
    let said = claude::whole(json!({"type": "text", "text": text}));
    let rest = claude::text(0, "failed. I fixed both.");
    replay.say(1, &[rest, said, claude::result()]);
    let thread = replay.names.last().unwrap().1.clone();
    common::finish(&replay.computer.engine.thread(&thread).unwrap());
    replay.finish();
}

#[test]
fn reconnect_snapshot() {
    let mut replay = replying("reconnect-snapshot", "Two tests ");
    replay.to(7);
    replay.phone = None;
    replay.computer.restart();
    replay.finish();
}

#[test]
fn removed_device() {
    let mut replay = Replay::new("removed-device");
    let title = "Add a dark mode toggle";
    replay.thread("thread-1", title, &[(title, "Done.")], opus());
    replay.to(6);
    let device = replay.keys.device.clone();
    replay.computer.listener().remove_device(&device).unwrap();
    replay.finish();
}

/// The prompt is sent, and the connection is lost before the reply.
fn lost_reply(name: &'static str) {
    let mut replay = Replay::new(name);
    replay.asked();
    replay.to(4);
    replay.engine_knows("00000000-0000-4000-8000-000000000003");
    replay.finish();
}

#[test]
fn repeated_prompt() {
    lost_reply("repeated-prompt");
}

#[test]
fn outcome() {
    lost_reply("outcome");
}

#[test]
fn settings_changed() {
    let mut replay = Replay::new("settings-changed");
    let exchange = ("Where is the theme set?", "The theme is set in `theme.rs`.");
    let sonnet = Model {
        id: Some("sonnet".into()),
        ..Model::default()
    };
    replay.thread("thread-1", exchange.0, &[exchange], sonnet);
    replay.finish();
}

#[test]
fn load_earlier() {
    let mut replay = Replay::new("load-earlier");
    let exchanges = [
        ("Where is the theme set?", "The theme is set in `theme.rs`."),
        ("Add a toggle for it.", "Done."),
    ];
    replay.thread("thread-1", exchanges[0].0, &exchanges, opus());
    // The example's page holds one turn.
    replay.computer.listener().set_page(1);
    replay.finish();
}

fn catalog() -> Catalog {
    let entry = |id: &str, name: &str, efforts: &[&str], level: &str| Entry {
        id: id.into(),
        name: name.into(),
        efforts: efforts.iter().map(|e| (*e).into()).collect(),
        level: Some(level.into()),
        resolved: id.into(),
        older: false,
    };
    let claude = Group {
        provider: Provider::Claude,
        backend: None,
        name: "Claude".into(),
        entries: vec![
            entry(
                "opus",
                "Opus",
                &["low", "medium", "high", "xhigh", "max"],
                "high",
            ),
            entry("sonnet", "Sonnet", &["low", "medium", "high"], "medium"),
        ],
        configured: Some("opus".into()),
        state: State::Ready,
        commands: Vec::new(),
    };
    let mut catalog = Catalog::loading();
    catalog.accept(Provider::Claude, Ok(vec![claude]));
    let missing = "Not installed on the computer where the agents run. Set it up there under Settings → Accounts.";
    catalog.accept(Provider::Codex, Err(missing));
    catalog
}

#[test]
fn start_thread() {
    let mut replay = Replay::new("start-thread");
    let project = replay.computer.project();
    git(&project, &["init", "-b", "main"]);
    git(&project, &["commit", "--allow-empty", "-m", "Base"]);
    replay.computer.engine.set_models(catalog());
    let held = replay.computer.engine.hold_steps();
    replay.to(9);
    // Lets the prompt be written down, and holds the worktree.
    held.send_blocking(()).unwrap();
    replay.to(15);
    drop(held);
    replay.finish();
}

#[test]
fn every_example_is_replayed() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/remote-protocol");
    let source = include_str!("examples.rs");
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        // Those are played in `boards.rs`.
        if name.starts_with("board") {
            continue;
        }
        assert!(source.contains(&format!("\"{name}\"")), "{name}");
    }
}
