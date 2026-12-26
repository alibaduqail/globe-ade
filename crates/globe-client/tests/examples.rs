//! Every example of the protocol, with this client as the app.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use common::{Tested, key, text};
use globe_client::{Auth, Outcome, Reach, Told, Why, new_id};
use globe_protocol::{ErrorCode, Op, Permissions, Response, Side, State, ThreadId, TurnState};
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path};

/// Plays one file. Whatever the app says in it, the client has to say too, by
/// itself or once its owner asks for it.
struct Example {
    tested: Tested,
    /// The client's ids by the ones of the file.
    ids: HashMap<String, String>,
}

/// The messages that a client sends without being asked.
const BY_ITSELF: [&str; 4] = ["sign_in", "pair", "watch_threads", "outcome"];

impl Example {
    fn play(name: &str) -> Self {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/remote-protocol");
        let file = fs::read_to_string(folder.join(format!("{name}.jsonl"))).unwrap();
        let lines: Vec<Value> = file
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let auth = match lines.iter().find(|line| line["message"]["op"] == "pair") {
            Some(line) => pair(&line["message"]),
            None => key(),
        };
        let mut example = Self {
            tested: Tested::new(auth),
            ids: HashMap::new(),
        };
        for (number, line) in lines.iter().enumerate() {
            let message = &line["message"];
            match line["from"].as_str().unwrap() {
                "app" => example.says(message, number),
                _ => example.hears(message),
            }
        }
        example
    }

    /// Looks up an id of the file in the client's words.
    fn translate(&self, message: &Value) -> String {
        let mut text = message.to_string();
        for (theirs, ours) in &self.ids {
            text = text.replace(theirs, ours);
        }
        text
    }

    fn hears(&mut self, message: &Value) {
        let tested = &mut self.tested;
        if message["type"] == "hello" {
            // A second one in a file starts a new connection.
            if tested.client.connected() {
                tested.close();
            }
            tested.client.retry(tested.now);
            tested.settle();
        }
        let text = self.translate(message);
        self.tested.hear_text(&text);
    }

    fn says(&mut self, message: &Value, number: usize) {
        let op = message["op"].as_str().unwrap();
        if op == "pair" && !self.tested.has_sent(op) {
            // A code works once, so another one is another client.
            self.tested = Tested::new(pair(message));
            self.tested.client.retry(self.tested.now);
            self.tested.hear(common::hello());
        }
        let known = |id: &Value| self.ids.contains_key(id.as_str().unwrap());
        let by_itself = BY_ITSELF.contains(&op) && !(op == "outcome" && !known(&message["of"]));
        // A copy with a cursor is watched again after a reconnect.
        if !by_itself && message.get("after").is_none() {
            self.ask(message);
        }
        let mut sent = self.tested.next_sent(op);
        let id = message["id"].as_str().unwrap().to_owned();
        self.ids.insert(id, sent["id"].as_str().unwrap().to_owned());
        let mut wanted: Value = serde_json::from_str(&self.translate(message)).unwrap();
        if op == "sign_in" && wanted["protocol"] == 2 {
            // The file has a newer app than this one.
            sent["protocol"] = 2.into();
        }
        // Left out or empty is the same.
        wanted.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        assert_eq!(sent, wanted, "line {}", number + 1);
    }

    /// Has the owner ask for what the app does next.
    fn ask(&mut self, message: &Value) {
        let client = &mut self.tested.client;
        let id = |field: &str| message[field].as_str().unwrap();
        let op: Op = serde_json::from_value(message.clone()).unwrap();
        match op {
            Op::WatchThread { thread, .. } => client.watch(thread),
            Op::Unwatch { .. } => {
                // Only the list is unwatched in the files, which a client
                // never does before it stops.
                let watch = self.ids[id("watch")].clone();
                let id = new_id().as_str().to_owned();
                let unwatch = serde_json::json!({"id": id, "op": "unwatch", "watch": watch});
                self.tested.sent.push_back(unwatch);
            }
            Op::LoadEarlier { thread, .. } => assert!(client.load_earlier(&thread)),
            Op::ListModels => client.list_models(),
            Op::Unpair => client.unpair(),
            Op::Ping => client.retry(self.tested.now),
            Op::ListChanges { thread } => assert!(client.list_changes(&thread).is_some()),
            Op::ReadChange { thread, change } => {
                assert!(client.read_change(&thread, change).is_some());
            }
            Op::Outcome { of } => client.remember(of, None, false),
            change => {
                let known = self.ids.get(id("id"));
                let id = known.map_or_else(new_id, |id| text(id));
                client.change(id, change);
            }
        }
    }

    fn thread(&self) -> ThreadId {
        text("thread-1")
    }

    fn last_text(&self) -> String {
        let turns = serde_json::to_value(&self.tested.copies[&self.thread()]).unwrap();
        let items = turns.as_array().unwrap().last().unwrap()["items"].clone();
        let mut texts = items.as_array().unwrap().iter().rev();
        texts
            .find_map(|item| item["text"].as_str())
            .unwrap()
            .to_owned()
    }

    fn outcomes(&self) -> Vec<Outcome> {
        let results = self.tested.results.iter();
        results.map(|(_, outcome)| outcome.clone()).collect()
    }

    fn refused_with(&self, code: ErrorCode) -> bool {
        matches!(self.outcomes().last(), Some(Outcome::Refused(error)) if error.code == code)
    }
}

fn pair(message: &Value) -> Auth {
    Auth::Pair {
        host: text("host-7f3a9c"),
        code: text(message["code"].as_str().unwrap()),
        name: message["name"].as_str().unwrap().into(),
    }
}

#[test]
fn every_example_is_played() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/remote-protocol");
    let source = include_str!("examples.rs");
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|kind| kind == "jsonl") {
            let name = path.file_stem().unwrap().to_str().unwrap();
            // Only phones show the boards of another computer.
            if name.starts_with("board") {
                continue;
            }
            let played = source.contains(&format!("play(\"{name}\")"));
            assert!(played, "{name} is not played");
        }
    }
}

#[test]
fn pairing_gives_a_key_and_a_wrong_code_does_not() {
    let paired = Example::play("pair").tested;
    assert_eq!(paired.reach, Reach::Connected);
    assert!(!paired.spaces.is_empty());
    assert!(matches!(
        &paired.others[..],
        [Told::Paired { device, key, .. }]
            if device.as_str() == "device-1" && key.expose() == "example-device-key-not-real"
    ));
    let refused = Example::play("pair-wrong-code").tested;
    assert!(matches!(
        refused.reach,
        Reach::Refused(Why::Said(error)) if error.code == ErrorCode::TooManyAttempts
    ));
}

#[test]
fn signing_in_and_out() {
    assert_eq!(Example::play("sign-in").tested.reach, Reach::Connected);
    assert_eq!(Example::play("unpair").tested.reach, Reach::Connected);
    let mut removed = Example::play("removed-device").tested;
    assert_eq!(removed.reach, Reach::Refused(Why::Removed));
    assert_eq!(removed.client.deadline(), None, "it would try again");
    removed.settle();
    let old = Example::play("version-mismatch").tested;
    assert_eq!(old.reach, Reach::Refused(Why::Update(Side::Computer)));
}

#[test]
fn the_list_and_the_models() {
    let list = Example::play("thread-list").tested;
    assert!(!list.spaces.is_empty() && !list.threads.is_empty());
    let started = Example::play("start-thread");
    let thread: ThreadId = text("thread-4");
    assert_eq!(started.outcomes(), [Outcome::ThreadStarted(thread.clone())]);
    assert_eq!(started.tested.threads[0].state, State::Running);
    assert_eq!(started.tested.copies[&thread].len(), 1);
    assert!(matches!(&started.tested.others[..], [Told::Models(groups)] if groups.len() == 2));
}

#[test]
fn a_reply_arrives_as_it_was_written() {
    let example = Example::play("stream-reply");
    assert_eq!(
        example.last_text(),
        "I'll add the toggle to the settings page."
    );
    assert_eq!(example.outcomes(), [Outcome::Started]);
    let status = &example.tested.status[&example.thread()];
    assert_eq!(status.state, State::Done);
    let example = Example::play("reconnect-changes");
    assert_eq!(example.last_text(), "Two tests failed. I fixed both.");
    let example = Example::play("reconnect-snapshot");
    assert!(!example.last_text().is_empty());
    let example = Example::play("load-earlier");
    let turns = &example.tested.copies[&example.thread()];
    let ids: Vec<_> = turns.iter().map(|turn| turn.header.id.as_str()).collect();
    assert_eq!(ids, ["1", "2"]);
    assert!(!example.tested.earlier);
}

#[test]
fn requests_are_answered_once() {
    for name in ["allowed", "denied"] {
        let example = match name {
            "allowed" => Example::play("permission-allowed"),
            _ => Example::play("permission-denied"),
        };
        assert_eq!(example.outcomes(), [Outcome::Done], "{name}");
        let status = &example.tested.status[&example.thread()];
        assert!(status.requests.is_empty(), "{name}");
    }
    let granted = Example::play("allowed-for-session");
    let status = &granted.tested.status[&granted.thread()];
    assert!(status.requests.is_empty() && status.allowed_for_session);
    let changed = Example::play("permissions-changed");
    assert!(changed.refused_with(ErrorCode::SettingsChanged));
    let status = &changed.tested.status[&changed.thread()];
    assert_eq!(status.settings.permissions, Permissions::Manual);
    assert_eq!(status.running_permissions, Some(Permissions::Bypass));
    assert!(Example::play("permission-closed").refused_with(ErrorCode::RequestClosed));
    assert_eq!(
        Example::play("question-answered").outcomes(),
        [Outcome::Done]
    );
}

#[test]
fn a_queued_prompt_runs() {
    let example = Example::play("prompt-queued");
    assert_eq!(example.outcomes(), [Outcome::Queued, Outcome::Ran]);
}

#[test]
fn a_thread_and_its_queue_are_organized() {
    let example = Example::play("organize");
    assert!(example.tested.client.offers("organize"));
    let refused = |outcome: &Outcome| matches!(outcome, Outcome::Refused(error) if error.code == ErrorCode::Failed);
    let outcomes = example.outcomes();
    assert_eq!(outcomes.len(), 6);
    assert_eq!(outcomes.iter().filter(|o| refused(o)).count(), 1);
    let [thread] = &example.tested.threads[..] else {
        panic!("{:?}", example.tested.threads);
    };
    assert_eq!(thread.title, "Find the theme");
    assert!(thread.pinned && thread.settled && !thread.archived);

    let example = Example::play("paused-queue");
    assert_eq!(example.outcomes()[..2], [Outcome::Done, Outcome::Done]);
    assert!(example.refused_with(ErrorCode::NotFound));
    let status = &example.tested.status[&example.thread()];
    assert!(!status.queue.paused && status.queue.prompts.is_empty());

    let example = Example::play("start-fresh");
    assert_eq!(example.outcomes(), [Outcome::Done]);
    let status = &example.tested.status[&example.thread()];
    assert!(status.lost_session.is_none() && status.error.is_none());
}

#[test]
fn what_an_agent_changed_is_read() {
    let example = Example::play("changes");
    assert!(example.tested.client.offers("changes"));
    let read = example.tested.others.iter().filter_map(|told| match told {
        Told::Read { result, .. } => Some(result),
        _ => None,
    });
    let read: Vec<_> = read.collect();
    let [
        Ok(Response::ChangeList(list)),
        Ok(Response::ChangeDiff(edited)),
        Ok(Response::ChangeDiff(new)),
        Ok(Response::ChangeDiff(icon)),
        Err(gone),
    ] = &read[..]
    else {
        panic!("{read:?}");
    };
    assert_eq!((list.files.len(), list.total), (5, 5));
    assert!(edited.diff.contains("\n-    Theme::Light\n+"));
    assert!(new.diff.ends_with("\n+The toggle saves what you pick.\n"));
    assert!(icon.binary && icon.diff.is_empty());
    assert_eq!(gone.code, ErrorCode::NotFound);
}

#[test]
fn a_late_stop_and_old_settings_change_nothing() {
    let example = Example::play("stop");
    assert!(example.refused_with(ErrorCode::TurnEnded));
    assert_eq!(example.outcomes()[0], Outcome::Done);
    let turns = &example.tested.copies[&example.thread()];
    let last = &turns.last().unwrap().header;
    assert_eq!(last.state, TurnState::Interrupted);
    assert!(Example::play("settings-changed").refused_with(ErrorCode::SettingsChanged));
}

#[test]
fn a_change_has_one_result() {
    let example = Example::play("repeated-prompt");
    assert_eq!(example.outcomes(), [Outcome::Started]);
    assert_eq!(example.tested.copies[&example.thread()].len(), 2);
    let example = Example::play("outcome");
    assert_eq!(example.outcomes(), [Outcome::Started, Outcome::Unknown]);
}
