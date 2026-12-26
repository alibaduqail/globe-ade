//! The recorded exchanges and the examples in the document are the protocol as
//! the phone app sees it. Both have to read and write back exactly.

use globe_protocol::{
    Body, Change, ClientMessage, Content, Cursor, ErrorCode, HostMessage, Progress, Response,
    Space, State, Status, Thread, ToolState, Turn, TurnState,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::PathBuf};

fn repository(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

enum Line {
    App(Value),
    Host(Value),
}

fn exchange(name: &str) -> Vec<Line> {
    let file = repository(&format!("fixtures/remote-protocol/{name}.jsonl"));
    let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    text.lines()
        .map(|line| {
            let mut line: Value = serde_json::from_str(line).expect(name);
            let message = line["message"].take();
            match line["from"].as_str() {
                Some("app") => Line::App(message),
                Some("host") => Line::Host(message),
                from => panic!("{name}: a line from {from:?}"),
            }
        })
        .collect()
}

fn exchanges() -> Vec<String> {
    let folder = repository("fixtures/remote-protocol");
    let mut names: Vec<String> = fs::read_dir(folder)
        .expect("fixtures")
        .map(|entry| entry.expect("fixture").path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "jsonl"))
        .map(|path| path.file_stem().expect("name").to_string_lossy().into())
        .collect();
    names.sort();
    names
}

/// Reads a message and checks that writing it again gives the same JSON, so no
/// field is lost, renamed or invented.
fn round_trip<T: DeserializeOwned + Serialize>(value: &Value, from: &str) -> T {
    let message: T =
        serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{from}: {e}\n{value}"));
    let written = serde_json::to_value(&message).expect("writes");
    assert_eq!(&written, value, "{from}");
    message
}

fn check_app(value: &Value, from: &str) {
    round_trip::<ClientMessage>(value, from);
    if let Err(rejected) = ClientMessage::parse(&value.to_string()) {
        panic!("{from}: {rejected:?}\n{value}");
    }
}

fn check_host(value: &Value, from: &str) {
    let message: HostMessage = round_trip(value, from);
    assert!(!matches!(message, HostMessage::Unknown), "{from}: {value}");
    // The examples show the words that the crate sends.
    if let HostMessage::Error { error }
    | HostMessage::Reply {
        body: Body::Error(error),
        ..
    } = message
    {
        if error.code == ErrorCode::Failed {
            // The live exchange checks the specific reason from the engine.
            assert!(!error.message.is_empty(), "{from}");
        } else {
            assert_eq!(error.message, error.code.message(), "{from}");
        }
    }
}

#[test]
fn every_example_line_reads_and_writes_back() {
    let names = exchanges();
    assert!(names.len() >= 15, "only {names:?}");
    let mut operations = Vec::new();
    for name in &names {
        for line in exchange(name) {
            match line {
                // A host that speaks version 1 refuses this one, as the next test shows.
                Line::App(value) if name == "version-mismatch" => {
                    round_trip::<ClientMessage>(&value, name);
                }
                Line::App(value) => {
                    check_app(&value, name);
                    operations.push(value["op"].as_str().expect("op").to_owned());
                }
                Line::Host(value) => check_host(&value, name),
            }
        }
    }
    operations.sort();
    operations.dedup();
    assert_eq!(
        operations,
        [
            "answer",
            "choose",
            "list_changes",
            "list_models",
            "load_earlier",
            "load_earlier_posts",
            "mark_read",
            "outcome",
            "pair",
            "pin_post",
            "ping",
            "post",
            "react",
            "read_change",
            "remove_post",
            "remove_queued",
            "rename",
            "resume_queue",
            "send_prompt",
            "set_pinned",
            "set_settled",
            "set_username",
            "sign_in",
            "start_fresh",
            "start_thread",
            "stop",
            "unpair",
            "unwatch",
            "watch_boards",
            "watch_posts",
            "watch_thread",
            "watch_threads",
        ]
    );
}

#[test]
fn a_newer_app_is_told_to_update_the_computer() {
    let lines = exchange("version-mismatch");
    let [_, Line::App(sign_in), Line::Host(refusal)] = &lines[..] else {
        panic!("hello, sign in, refusal");
    };
    let rejected = ClientMessage::parse(&sign_in.to_string()).expect_err("version 2");
    let written = serde_json::to_value(rejected.into_message()).expect("writes");
    assert_eq!(&written, refusal);
}

#[test]
fn every_example_in_the_document_reads_and_writes_back() {
    let document = fs::read_to_string(repository("docs/remote-protocol.md")).expect("document");
    let mut found = 0;
    for block in document.split("```json\n").skip(1) {
        let block = block.split("```").next().expect("a closed block");
        for value in serde_json::Deserializer::from_str(block).into_iter::<Value>() {
            let value = value.unwrap_or_else(|e| panic!("{e}\n{block}"));
            if value.get("op").is_some() {
                check_app(&value, "docs/remote-protocol.md");
            } else {
                check_host(&value, "docs/remote-protocol.md");
            }
            found += 1;
        }
    }
    assert!(found > 30, "only {found} examples were read");
}

/// What a phone holds: the least code that can follow the protocol.
#[derive(Default)]
struct Phone {
    spaces: BTreeMap<String, Space>,
    threads: BTreeMap<String, Thread>,
    turns: Vec<Turn>,
    earlier: bool,
    cursor: Option<Cursor>,
    status: Option<Status>,
}

impl Phone {
    fn after(name: &str) -> Self {
        let mut phone = Self::default();
        for line in exchange(name) {
            if let Line::Host(value) = line {
                phone.hear(serde_json::from_value(value).expect(name));
            }
        }
        phone
    }

    fn hear(&mut self, message: HostMessage) {
        match message {
            HostMessage::List {
                spaces, threads, ..
            } => {
                let spaces = spaces.into_iter().map(|s| (s.id.as_str().into(), s));
                self.spaces = spaces.collect();
                let threads = threads.into_iter().map(|t| (t.id.as_str().into(), t));
                self.threads = threads.collect();
            }
            HostMessage::PutSpace { space, .. } => {
                self.spaces.insert(space.id.as_str().into(), space);
            }
            HostMessage::RemoveSpace { space, .. } => {
                self.spaces.remove(space.as_str());
            }
            HostMessage::PutThread { thread, .. } => {
                self.threads.insert(thread.id.as_str().into(), thread);
            }
            HostMessage::RemoveThread { thread, .. } => {
                self.threads.remove(thread.as_str());
            }
            HostMessage::Snapshot {
                cursor,
                turns,
                earlier,
                ..
            } => {
                (self.turns, self.cursor, self.earlier) = (turns, Some(cursor), earlier);
            }
            HostMessage::Changes {
                cursor, changes, ..
            } => {
                for change in changes {
                    self.apply(change);
                }
                self.cursor = Some(cursor);
            }
            HostMessage::Status { status, .. } => self.status = Some(status),
            HostMessage::Reply {
                body: Body::Result(Response::EarlierTurns { mut turns, earlier }),
                ..
            } => {
                turns.append(&mut self.turns);
                (self.turns, self.earlier) = (turns, earlier);
            }
            _ => {}
        }
    }

    fn apply(&mut self, change: Change) {
        match change {
            Change::PutTurn { turn: header } => {
                match self.turns.iter_mut().find(|t| t.header.id == header.id) {
                    Some(turn) => turn.header = header,
                    None => self.turns.push(Turn {
                        header,
                        items: Vec::new(),
                    }),
                }
            }
            Change::PutItem { turn, item } => {
                let Some(turn) = self.turns.iter_mut().find(|t| t.header.id == turn) else {
                    return;
                };
                match turn.items.iter_mut().find(|i| i.id == item.id) {
                    Some(held) => {
                        // What the appends built is what the host settles on.
                        if let (Some(built), Some(settled)) =
                            (words(&held.content), words(&item.content))
                        {
                            assert_eq!(built, settled);
                        }
                        *held = item;
                    }
                    None => turn.items.push(item),
                }
            }
            Change::Append { turn, item, text } => {
                let held = self.turns.iter_mut().find(|t| t.header.id == turn);
                let held = held.and_then(|t| t.items.iter_mut().find(|i| i.id == item));
                if let Some(
                    Content::Text { text: so_far, .. } | Content::Thinking { text: so_far, .. },
                ) = held.map(|item| &mut item.content)
                {
                    so_far.push_str(&text);
                }
            }
            _ => {}
        }
    }

    fn texts(&self, turn: usize) -> Vec<&str> {
        let items = &self.turns[turn].items;
        items.iter().filter_map(|i| words(&i.content)).collect()
    }

    fn turn_state(&self, turn: usize) -> &TurnState {
        &self.turns[turn].header.state
    }

    fn status(&self) -> &Status {
        self.status.as_ref().expect("a status")
    }
}

fn words(content: &Content) -> Option<&str> {
    match content {
        Content::Text { text, .. } | Content::Thinking { text, .. } => Some(text),
        Content::Tool { .. } => None,
    }
}

fn tool(phone: &Phone) -> &ToolState {
    let items = &phone.turns[1].items;
    items
        .iter()
        .find_map(|item| match &item.content {
            Content::Tool { state, .. } => Some(state),
            _ => None,
        })
        .expect("a tool call")
}

#[test]
fn a_snapshot_and_its_changes_reach_the_reply() {
    let phone = Phone::after("stream-reply");
    assert_eq!(
        phone.texts(1),
        [
            "The toggle belongs in settings.",
            "I'll add the toggle to the settings page."
        ]
    );
    assert!(matches!(tool(&phone), ToolState::Done { .. }));
    assert_eq!(*phone.turn_state(1), TurnState::Completed);
    assert_eq!(phone.status().state, State::Done);
    assert_eq!(phone.cursor.map(|c| c.seq), Some(24));
}

#[test]
fn an_answer_settles_the_request() {
    let allowed = Phone::after("permission-allowed");
    assert!(matches!(
        tool(&allowed),
        ToolState::Done {
            shortened: false,
            ..
        }
    ));
    let denied = Phone::after("permission-denied");
    assert!(matches!(tool(&denied), ToolState::Failed { .. }));
    let closed = Phone::after("permission-closed");
    assert!(matches!(tool(&closed), ToolState::Running));
    let answered = Phone::after("question-answered");
    assert!(matches!(tool(&answered), ToolState::Done { .. }));
    for phone in [allowed, denied, closed, answered] {
        assert!(phone.status().requests.is_empty());
    }
}

#[test]
fn a_queued_prompt_runs_after_the_turn_and_a_stop_ends_one() {
    let queued = Phone::after("prompt-queued");
    assert_eq!(*queued.turn_state(1), TurnState::Completed);
    assert_eq!(*queued.turn_state(2), TurnState::Running);
    assert!(queued.turns[2].header.prompt_id.is_some());
    assert!(queued.status().queue.prompts.is_empty());

    let stopped = Phone::after("stop");
    assert_eq!(*stopped.turn_state(1), TurnState::Interrupted);
    assert!(matches!(
        stopped.turns[1].items[0].content,
        Content::Text {
            state: Progress::Aborted,
            ..
        }
    ));
    assert_eq!(stopped.status().state, State::Stopped);
}

#[test]
fn a_phone_catches_up_by_changes_or_by_a_new_snapshot() {
    let resumed = Phone::after("reconnect-changes");
    assert_eq!(resumed.texts(1), ["Two tests failed. I fixed both."]);
    assert_eq!(*resumed.turn_state(1), TurnState::Completed);
    assert_eq!(resumed.cursor.map(|c| c.seq), Some(84));

    let replaced = Phone::after("reconnect-snapshot");
    assert_eq!(replaced.turns.len(), 2);
    assert_eq!(*replaced.turn_state(1), TurnState::Abandoned);
    assert_eq!(
        replaced.cursor.map(|c| c.run.as_str().to_owned()),
        Some("run-9d02".into())
    );
}

#[test]
fn the_list_and_older_turns_end_up_right() {
    let list = Phone::after("thread-list");
    assert_eq!(list.spaces.keys().collect::<Vec<_>>(), ["space-1"]);
    assert_eq!(list.threads.keys().collect::<Vec<_>>(), ["thread-1"]);
    assert!(!list.threads["thread-1"].unread);

    let loaded = Phone::after("load-earlier");
    let ids: Vec<_> = loaded.turns.iter().map(|t| t.header.id.as_str()).collect();
    assert_eq!((ids, loaded.earlier), (vec!["1", "2"], false));

    let started = Phone::after("start-thread");
    assert_eq!(*started.turn_state(0), TurnState::Running);
    assert!(started.threads.contains_key("thread-4"));
}

#[test]
fn a_repeated_prompt_id_runs_once() {
    let phone = Phone::after("repeated-prompt");
    let sent = phone
        .turns
        .iter()
        .filter(|turn| turn.header.prompt_id.is_some());
    assert_eq!(sent.count(), 1);
}

#[test]
fn a_removed_device_hears_why_twice() {
    let codes: Vec<ErrorCode> = exchange("removed-device")
        .into_iter()
        .filter_map(|line| match line {
            Line::Host(value) => match serde_json::from_value(value).expect("host line") {
                HostMessage::Error { error }
                | HostMessage::Reply {
                    body: Body::Error(error),
                    ..
                } => Some(error.code),
                _ => None,
            },
            Line::App(_) => None,
        })
        .collect();
    assert_eq!(codes, [ErrorCode::DeviceRemoved; 2]);
}
