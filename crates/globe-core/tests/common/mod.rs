//! Replays the recorded Claude Code sessions in `fixtures/claude-code`.

#![allow(dead_code)]

use std::path::PathBuf;

use globe_core::claude::{self, Decoder};
use globe_core::session::{
    BlockState, Event, Item, ItemContent, Seq, Session, ToolCall, Turn, TurnState,
};
use serde_json::Value;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-code")
}

/// Every recorded session. `models` is an exchange that starts none.
pub fn recording_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixtures())
        .expect("the fixtures folder exists")
        .filter_map(|entry| {
            let name = entry.expect("readable entry").file_name();
            name.to_str()?.strip_suffix(".jsonl").map(str::to_owned)
        })
        .filter(|name| name != "models")
        .collect();
    names.sort();
    names
}

/// One recorded line: who wrote it and what.
pub struct Record {
    pub dir: String,
    pub msg: Value,
}

pub fn records(name: &str) -> Vec<Record> {
    let path = fixtures().join(format!("{name}.jsonl"));
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .lines()
        .map(|line| {
            let mut record: Value = serde_json::from_str(line).expect("a recorded line is JSON");
            Record {
                dir: record["dir"].as_str().expect("dir is a string").to_owned(),
                msg: record["msg"].take(),
            }
        })
        .collect()
}

/// The `result` lines Claude Code wrote, for expected values.
pub fn results(name: &str) -> Vec<Value> {
    records(name)
        .into_iter()
        .filter(|r| r.dir == "out" && r.msg["type"] == "result")
        .map(|r| r.msg)
        .collect()
}

/// A line as the host sees it.
pub enum Line {
    /// Written to stdout by the CLI.
    Out(String),
    /// Written to stdin by the host.
    In(String),
    /// The process ended with this exit code.
    End(Option<i32>),
    /// A new process took over the session.
    Start,
    /// Something the host did to the process. The model has no event for it.
    Host,
}

impl From<Record> for Line {
    fn from(record: Record) -> Self {
        match record.dir.as_str() {
            "out" => Line::Out(record.msg.to_string()),
            "in" => Line::In(record.msg.to_string()),
            "end" => Line::End(
                record.msg["exit_code"]
                    .as_i64()
                    .map(|code| i32::try_from(code).expect("exit code fits i32")),
            ),
            "host" => Line::Host,
            other => panic!("unknown dir {other}"),
        }
    }
}

pub fn recording(name: &str) -> Vec<Line> {
    records(name).into_iter().map(Line::from).collect()
}

/// One applied event and the session right after it.
pub struct Step {
    pub seq: Seq,
    pub event: Event,
    pub after: Session,
}

pub struct Replay {
    pub steps: Vec<Step>,
    pub session: Session,
    pub parse_errors: usize,
}

impl Replay {
    pub fn position(&self, wanted: impl Fn(&Event) -> bool) -> usize {
        self.steps
            .iter()
            .position(|s| wanted(&s.event))
            .expect("the replay has such an event")
    }

    /// The session right after the first event that matches.
    pub fn after_first(&self, wanted: impl Fn(&Event) -> bool) -> &Session {
        &self.steps[self.position(wanted)].after
    }
}

/// Whether Globe writes such a line by itself, as when an interrupt leaves a
/// command running, a request can't be answered or it asks for the plan. No event
/// says so.
pub fn by_itself(line: &str) -> bool {
    let line: Value = serde_json::from_str(line).expect("a recorded line is JSON");
    let asks = ["stop_task", "initialize", "get_usage"];
    asks.iter().any(|kind| line["request"]["subtype"] == *kind)
        || line["response"]["subtype"] == "error"
}

/// Stdout lines go through `parse` and a `Decoder`, stdin lines become
/// `Sent`, and the end of the process becomes `ProcessExited`.
pub fn replay(lines: impl IntoIterator<Item = Line>) -> Replay {
    let mut session = Session::new();
    let mut decoder = Decoder::new();
    let mut steps = Vec::new();
    let mut parse_errors = 0;
    for line in lines {
        let events = match line {
            Line::Out(text) => match claude::parse(&text) {
                Ok(incoming) => decoder.decode(incoming),
                Err(_) => {
                    parse_errors += 1;
                    continue;
                }
            },
            Line::In(text) if by_itself(&text) => continue,
            Line::In(text) => {
                let sent =
                    claude::parse_host_line(&text).expect("a recorded stdin line is a command");
                vec![Event::Sent(sent.command)]
            }
            Line::End(code) => vec![Event::ProcessExited { code }],
            Line::Start => {
                decoder.restart();
                vec![Event::ProcessStarted]
            }
            Line::Host => continue,
        };
        for event in events {
            let seq = session.apply(event.clone());
            steps.push(Step {
                seq,
                event,
                after: session.clone(),
            });
        }
    }
    Replay {
        steps,
        session,
        parse_errors,
    }
}

/// What a user would see of a turn: its items without their opaque block ids.
#[derive(Debug, PartialEq)]
pub struct SeenTurn {
    prompt: Option<String>,
    state: TurnState,
    items: Vec<(BlockState, ItemContent)>,
}

pub fn transcript(session: &Session) -> Vec<SeenTurn> {
    session
        .turns()
        .iter()
        .map(|t| SeenTurn {
            prompt: t.prompt.clone(),
            state: t.state.clone(),
            items: t
                .items
                .iter()
                .map(|i| (i.state, i.content.clone()))
                .collect(),
        })
        .collect()
}

pub fn only<T: std::fmt::Debug>(items: &[T]) -> &T {
    match items {
        [item] => item,
        _ => panic!("expected exactly one, got {items:?}"),
    }
}

pub fn texts(turn: &Turn) -> Vec<&str> {
    turn.items
        .iter()
        .filter_map(|i| match &i.content {
            ItemContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

pub fn tool_call(item: &Item) -> &ToolCall {
    match &item.content {
        ItemContent::ToolCall(call) => call,
        other => panic!("expected a tool call, got {other:?}"),
    }
}
