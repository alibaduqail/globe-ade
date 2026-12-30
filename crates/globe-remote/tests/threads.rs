//! What a signed-in phone watches and does, against the real engine.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use common::{
    ALLOW, Computer, DENY, INTERRUPT, Phone, QUESTION, TEXT, Watched, finish, flood, git, prompt,
    replay, settings,
};
use globe_engine::{history::Record, thread::Action};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, time::Duration};

/// A paired phone that watches a new thread of this computer.
fn watching(computer: &Computer) -> (Phone, String, Watched) {
    let (mut phone, _) = computer.pair();
    let thread = computer.thread().id().to_owned();
    let watched = phone.watch_thread(&thread, None);
    (phone, thread, watched)
}

fn answer(thread: &str, request: &Value, answer: Value) -> Value {
    json!({"thread": thread, "request": request["id"], "answer": answer})
}

#[test]
fn a_prompt_runs_and_its_reply_reaches_the_phone() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let (mut phone, thread, mut watched) = watching(&computer);
    assert_eq!(watched.kinds, ["snapshot", "status"]);
    assert!(watched.turns.is_empty());
    let text = "In two sentences, say what a git worktree is.";
    let id = phone.send("send_prompt", prompt(&thread, text));
    assert_eq!(phone.reply(&id)["result"]["kind"], "started");
    watched.until(&mut phone, |w| w.finished(1) && w.status["state"] == "done");
    let turn = &watched.turns[0];
    assert_eq!(turn["id"], "1");
    assert_eq!(turn["prompt"], text);
    assert_eq!(turn["prompt_id"], id.as_str());
    assert_eq!(turn["state"], "completed");
    assert!(watched.text().starts_with("A git worktree is a feature"));

    // What the watch built up is what a new one is told.
    let fresh = phone.watch_thread(&thread, None);
    assert_eq!(fresh.turns, watched.turns);
}

#[test]
fn the_list_follows_the_threads() {
    let computer = Computer::new(&replay(ALLOW, &[]));
    let (mut phone, _) = computer.pair();
    let watch = phone.send("watch_threads", Value::Null);
    phone.reply(&watch);
    let list = phone.next();
    assert_eq!(list["type"], "list", "{list}");
    assert_eq!(list["threads"], json!([]));
    let space = &list["spaces"][0];
    assert_eq!(space["id"], computer.space().as_str());
    assert_eq!(space["name"], "paper-planes");
    assert_eq!(space["colors"], json!(["#ffaf8c", "#bba6ff"]));
    // The phone never learns where anything is on the computer.
    let folder = computer.project().display().to_string();
    assert!(!list.to_string().contains(&folder), "{list}");

    let text = "Create a file named hello.txt";
    let fields = json!({"space": space["id"], "text": text, "settings": settings()});
    let started = phone.result("start_thread", fields);
    assert_eq!(started["kind"], "thread_started");
    let thread = started["thread"].as_str().unwrap().to_owned();
    let entry = |phone: &mut Phone, done: &dyn Fn(&Value) -> bool| {
        phone.find(|m| m["type"] == "put_thread" && m["watch"] == watch.as_str() && done(m))["thread"]
            .clone()
    };
    let waiting = entry(&mut phone, &|m| m["thread"]["state"] == "waiting");
    assert_eq!(waiting["id"], thread.as_str());
    assert_eq!(waiting["title"], text);
    assert_eq!(waiting["needs_attention"], true);

    let mut watched = phone.watch_thread(&thread, None);
    let request = watched.request(&mut phone);
    phone.result(
        "answer",
        answer(&thread, &request, json!({"kind": "allow"})),
    );
    let done = entry(&mut phone, &|m| m["thread"]["state"] == "done");
    assert_eq!(done["unread"], true);
    assert_eq!(done["needs_attention"], false);
    phone.result("mark_read", json!({"thread": thread}));
    entry(&mut phone, &|m| m["thread"]["unread"] == false);
}

/// The desk shows each step of an agent. A phone on a slow link is only told what
/// it can show.
#[test]
fn a_phone_is_not_told_the_same_about_a_thread_twice() {
    let computer = Computer::new(&replay(ALLOW, &[]));
    let (mut phone, _) = computer.pair();
    let watch = phone.send("watch_threads", Value::Null);
    phone.reply(&watch);
    let space = phone.next()["spaces"][0]["id"].clone();
    let fields = json!({"space": space, "text": "Create hello.txt", "settings": settings()});
    let started = phone.result("start_thread", fields);
    let thread = started["thread"].as_str().unwrap().to_owned();
    let mut told = Vec::new();
    while told.last().is_none_or(|t: &Value| t["state"] != "done") {
        let entry = phone.find(|m| m["type"] == "put_thread")["thread"].clone();
        if entry["state"] == "waiting" && entry != *told.last().unwrap_or(&Value::Null) {
            let mut watched = phone.watch_thread(&thread, None);
            let request = watched.request(&mut phone);
            let allow = answer(&thread, &request, json!({"kind": "allow"}));
            phone.result("answer", allow);
        }
        told.push(entry);
    }
    assert!(told.windows(2).all(|pair| pair[0] != pair[1]), "{told:#?}");
}

#[test]
fn a_permission_shows_its_exact_input_and_only_the_first_answer_counts() {
    let computer = Computer::new(&replay(ALLOW, &[]));
    let (mut phone, keys) = computer.pair();
    let mut second = computer.sign_in(&keys);
    let thread = computer.thread().id().to_owned();
    let mut watched = phone.watch_thread(&thread, None);
    let mut other = second.watch_thread(&thread, None);
    phone.result("send_prompt", prompt(&thread, "Create a file"));
    let request = watched.request(&mut phone);
    assert_eq!(request["kind"], "permission");
    assert_eq!(request["tool"], "Bash");
    assert_eq!(request["deny_text"], "sent");
    let command = request["input"]["command"].as_str().unwrap();
    assert!(
        command.starts_with("printf 'hi' > /private/tmp/"),
        "{command}"
    );
    assert!(command.ends_with("hello.txt"), "{command}");
    assert_eq!(other.request(&mut second)["id"], request["id"]);

    let allow = answer(&thread, &request, json!({"kind": "allow"}));
    assert_eq!(phone.result("answer", allow.clone())["kind"], "done");
    assert_eq!(second.refused("answer", allow), "request_closed");
    watched.until(&mut phone, |w| w.finished(1));
    other.until(&mut second, |w| w.finished(1));
    assert_eq!(other.turns, watched.turns);
    let tool = watched.items().find(|item| item["kind"] == "tool").unwrap();
    assert_eq!(tool["name"], "Bash");
    assert_eq!(tool["state"], "done");
    assert_eq!(tool["input"], command);
    assert!(computer.received().contains(r#""behavior":"allow""#));
}

#[test]
fn an_open_request_comes_ahead_of_the_transcript() {
    let computer = Computer::new(&replay(ALLOW, &[]));
    let (mut phone, thread, mut watched) = watching(&computer);
    assert_eq!(watched.kinds, ["snapshot", "status"]);
    phone.result("send_prompt", prompt(&thread, "Create a file"));
    let request = watched.request(&mut phone);
    let id = phone.send("watch_thread", json!({"thread": thread}));
    phone.reply(&id);
    let early = phone.find(|m| m["watch"] == id.as_str());
    assert_eq!(early["type"], "early_status", "{early}");
    assert_eq!(early["status"]["requests"][0], request);
    let whole = phone.find(|m| m["watch"] == id.as_str());
    assert_eq!(whole["type"], "snapshot", "{whole}");
    // An app that doesn't know the early one ignores it, and gets it here.
    let status = phone.find(|m| m["watch"] == id.as_str());
    assert_eq!(status["type"], "status", "{status}");
    assert_eq!(status["status"], early["status"]);
}

#[test]
fn what_became_of_a_change_comes_before_a_transcript() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let (mut phone, thread, _) = watching(&computer);
    let lost = phone.send("mark_read", json!({"thread": thread}));
    phone.reply(&lost);
    let asked = "33333333-3333-4333-8333-333333333333";
    let watch = "44444444-4444-4444-8444-444444444444";
    phone.send_together(&[
        (asked, "outcome", json!({"of": lost})),
        (watch, "watch_thread", json!({"thread": thread})),
    ]);
    let first = phone.next();
    assert_eq!(first["id"], asked, "{first}");
    assert_eq!(first["result"]["result"]["kind"], "done", "{first}");
}

#[test]
fn the_local_board_is_private_even_when_a_phone_knows_a_thread_id() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let mut saved = serde_json::to_value(Record::new(computer.project())).unwrap();
    saved["board_agent"] = json!("main");
    let mut record: Record = serde_json::from_value(saved).unwrap();
    record
        .session
        .import_exchange("Private task".into(), "Result".into());
    let id = record.id.clone();
    let _board = computer.engine.adopt(record, Default::default());
    let (mut phone, _) = computer.pair();
    let watch = phone.send("watch_threads", Value::Null);
    phone.reply(&watch);
    let list = phone.next();
    assert!(list["threads"].as_array().unwrap().is_empty());
    for action in ["watch_thread", "mark_read", "list_changes"] {
        assert_eq!(phone.refused(action, json!({"thread": id})), "not_found");
    }
    for (op, fields) in [
        ("read_change", json!({"thread": id, "change": "file"})),
        ("load_earlier", json!({"thread": id, "before": "2"})),
        ("rename", json!({"thread": id, "title": "Rename it"})),
        ("set_pinned", json!({"thread": id, "pinned": true})),
        ("remove_queued", json!({"thread": id, "entry": "first"})),
    ] {
        assert_eq!(phone.refused(op, fields), "not_found", "{op}");
    }
    assert_eq!(
        phone.refused("send_prompt", prompt(&id, "change it")),
        "not_found"
    );
}

#[test]
fn archiving_on_the_desktop_stops_an_existing_phone_watch() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let mut record = Record::new(computer.project());
    record
        .session
        .import_exchange("Question".into(), "Answer".into());
    let handle = computer.engine.adopt(record, Default::default());
    let (mut phone, keys) = computer.pair();
    assert_eq!(phone.watch_thread(handle.id(), None).turns.len(), 1);

    handle.desk(Action::Archive).unwrap();
    assert!(
        phone.read().is_none(),
        "the watch sent more of an archived thread"
    );
    let mut back = computer.sign_in(&keys);
    let fields = json!({"thread": handle.id()});
    assert_eq!(back.refused("watch_thread", fields), "not_found");
    handle.desk(Action::Unarchive).unwrap();
    assert_eq!(back.watch_thread(handle.id(), None).turns.len(), 1);
}

#[test]
fn a_new_list_distinguishes_settled_and_archived_threads() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let mut ids = Vec::new();
    let states = [(false, false), (true, false), (false, true)];
    for (settled, archived) in states {
        let mut record = Record::new(computer.project());
        record
            .session
            .import_exchange("Question".into(), "Answer".into());
        record.settled = settled;
        if archived {
            record.visibility = globe_engine::history::Visibility::Archived;
        }
        let thread = computer.engine.adopt(record, Default::default());
        ids.push(thread.id().to_owned());
    }
    let (mut phone, _) = computer.pair();
    let watch = phone.send("watch_threads", Value::Null);
    phone.reply(&watch);
    let list = phone.next();
    let threads = list["threads"].as_array().unwrap();
    assert_eq!(
        threads.len(),
        2,
        "only unarchived entries belong in the active list"
    );
    for (id, (settled, archived)) in ids.iter().zip(states) {
        let thread = threads.iter().find(|t| t["id"] == id.as_str());
        if archived {
            assert!(thread.is_none(), "{list}");
            for op in ["watch_thread", "list_changes", "mark_read"] {
                assert_eq!(
                    phone.refused(op, json!({"thread": id})),
                    "not_found",
                    "{op}"
                );
            }
            let handle = computer.engine.thread(id).expect("retained on the host");
            handle
                .desk(globe_engine::thread::Action::Unarchive)
                .expect("restore");
            let restored =
                phone.find(|m| m["type"] == "put_thread" && m["thread"]["id"] == id.as_str());
            assert_eq!(restored["thread"]["archived"], false);
            assert_eq!(phone.watch_thread(id, None).turns.len(), 1);
            continue;
        }
        let thread = thread.unwrap_or_else(|| panic!("{list}"));
        assert_eq!(thread["settled"], settled);
        assert_eq!(thread["archived"], false);
    }
}

/// A CLI that asks to run the tests and offers to stop asking about them.
fn offering() -> String {
    let init =
        json!({"type": "system", "subtype": "init", "session_id": "s", "model": "m", "cwd": "/"});
    let asks = json!({"type": "control_request", "request_id": "request-1", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "call",
        "input": {"command": "cargo test"},
        "permission_suggestions": [{"type": "addRules", "behavior": "allow",
            "destination": "localSettings",
            "rules": [{"toolName": "Bash", "ruleContent": "cargo test"}]}]}});
    let result = json!({"type": "result", "subtype": "success", "is_error": false});
    format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> received
  case "$line" in
    *'"type":"user"'*) printf '%s\n' '{init}' '{asks}' ;;
    *control_response*) printf '%s\n' '{result}' ;;
  esac
done
"#
    )
}

/// Only the computer can allow something for a session.
#[test]
fn a_phones_allow_is_for_one_request_even_when_more_is_on_offer() {
    let computer = Computer::new(&offering());
    let (mut phone, thread, mut watched) = watching(&computer);
    phone.result("send_prompt", prompt(&thread, "Run the tests"));
    let request = watched.request(&mut phone);
    assert!(request.get("grants").is_none(), "{request}");
    let more = answer(&thread, &request, json!({"kind": "allow_for_session"}));
    assert_eq!(phone.refused("answer", more), "invalid_message");
    // Whatever else an allow carries is ignored.
    let allow = json!({"kind": "allow", "for_session": true, "destination": "session"});
    phone.result("answer", answer(&thread, &request, allow));
    watched.until(&mut phone, |w| w.finished(1));
    let received = computer.received();
    assert!(received.contains(r#""behavior":"allow""#), "{received}");
    assert!(!received.contains("updatedPermissions"), "{received}");
    assert!(watched.status.get("allowed_for_session").is_none());
}

#[test]
fn a_denial_carries_its_words_to_claude() {
    let computer = Computer::new(&replay(DENY, &[]));
    let (mut phone, thread, mut watched) = watching(&computer);
    phone.result("send_prompt", prompt(&thread, "Create a file"));
    let request = watched.request(&mut phone);
    let deny = json!({"kind": "deny", "message": "Name it goodbye.txt instead."});
    phone.result("answer", answer(&thread, &request, deny));
    watched.until(&mut phone, |w| w.finished(1));
    let received = computer.received();
    assert!(received.contains(r#""behavior":"deny""#), "{received}");
    assert!(
        received.contains("Name it goodbye.txt instead."),
        "{received}"
    );
}

#[test]
fn a_question_is_answered_with_its_options() {
    let computer = Computer::new(&replay(QUESTION, &[]));
    let (mut phone, thread, mut watched) = watching(&computer);
    phone.result("send_prompt", prompt(&thread, "Tabs or spaces?"));
    let request = watched.request(&mut phone);
    assert_eq!(request["kind"], "question");
    let question = &request["questions"][0];
    assert_eq!(question["text"], "Do you prefer tabs or spaces?");
    assert_eq!(question["multi_select"], false);
    assert!(question.get("allow_custom_answer").is_none());
    let custom = json!({"kind": "choices", "choices": [["Something else"]]});
    assert_eq!(
        phone.refused("answer", answer(&thread, &request, custom)),
        "invalid_message"
    );
    let chosen = question["options"][0]["label"].as_str().unwrap().to_owned();
    let choices = json!({"kind": "choices", "choices": [[chosen]]});
    phone.result("answer", answer(&thread, &request, choices));
    watched.until(&mut phone, |w| w.finished(1));
    let received = computer.received();
    assert!(received.contains(r#""behavior":"allow""#), "{received}");
    assert!(received.contains(&format!(r#":"{chosen}""#)), "{received}");
}

#[test]
fn stop_ends_one_turn_once() {
    let computer = Computer::new(&replay(INTERRUPT, &[]));
    let (mut phone, thread, mut watched) = watching(&computer);
    phone.result("send_prompt", prompt(&thread, "Create a file"));
    watched.request(&mut phone);
    let stop = |turn: &str| json!({"thread": thread, "turn": turn});
    assert_eq!(phone.refused("stop", stop("2")), "turn_ended");
    assert_eq!(phone.refused("stop", stop("first")), "turn_ended");
    let first = phone.send("stop", stop("1"));
    let second = phone.send("stop", stop("1"));
    assert_eq!(phone.reply(&first)["result"]["kind"], "done");
    let second = phone.reply(&second);
    assert!(
        second["result"]["kind"] == "done" || second["error"]["code"] == "turn_ended",
        "{second}"
    );
    watched.until(&mut phone, |w| {
        w.finished(1) && w.status["state"] == "stopped"
    });
    assert_eq!(watched.turns[0]["state"], "interrupted");
    assert_eq!(phone.refused("stop", stop("1")), "turn_ended");
}

#[test]
fn one_prompt_id_reaches_the_agent_once_even_after_a_restart() {
    let mut computer = Computer::new(&replay(TEXT, &[]));
    let (mut phone, keys) = computer.pair();
    let thread = computer.thread().id().to_owned();
    let id = "11111111-1111-4111-8111-111111111111";
    let fields = prompt(&thread, "What is a git worktree?");
    phone.send_as(id, "send_prompt", fields.clone());
    let first = phone.reply(id);
    assert_eq!(first["result"]["kind"], "started");
    phone.send_as(id, "send_prompt", fields.clone());
    assert_eq!(phone.reply(id), first);
    let outcome = phone.result("outcome", json!({"of": id}));
    assert_eq!(
        outcome,
        json!({"kind": "outcome", "result": first["result"]})
    );
    assert_eq!(
        phone.refused(
            "outcome",
            json!({"of": "22222222-2222-4222-8222-222222222222"})
        ),
        "outcome_unknown"
    );
    finish(&computer.engine.thread(&thread).unwrap());
    let sent = computer.received();

    computer.restart();
    let mut phone = computer.sign_in(&keys);
    phone.send_as(id, "send_prompt", fields);
    assert!(phone.reply(id)["error"].is_null());
    let watched = phone.watch_thread(&thread, None);
    assert_eq!(watched.turns.len(), 1);
    assert_eq!(computer.received(), sent);
}

/// The text recording, with `extra` more pieces of reply before its third one,
/// each of them this many bytes longer.
fn long_reply(extra: usize, longer: usize) -> String {
    let third = TEXT
        .lines()
        .find(|line| line.contains(" second ("))
        .unwrap();
    // The agent numbers its messages, and a number it has used before is skipped.
    let padded = third.replace(" second (", &format!(" second ({}", "x".repeat(longer)));
    let pieces: String = (0..extra)
        .map(|i| padded.replace("000000000009", &format!("1{i:011}")) + "\n")
        .chain([third.replace("000000000009", &format!("1{extra:011}")) + "\n"])
        .collect();
    TEXT.replacen(&format!("{third}\n"), &pieces, 1)
}

#[test]
fn a_phone_that_comes_back_catches_up() {
    let computer = Computer::new(&replay(TEXT, &[(" second (", "go")]));
    let (mut phone, keys) = computer.pair();
    let thread = computer.thread();
    let mut watched = phone.watch_thread(thread.id(), None);
    phone.result(
        "send_prompt",
        prompt(thread.id(), "What is a git worktree?"),
    );
    watched.until(&mut phone, |w| w.text().contains("lets you"));
    drop(phone);
    // Losing the phone stops nothing.
    computer.release("go");
    finish(&thread);

    // Close enough behind, it gets only what it missed.
    let mut phone = computer.sign_in(&keys);
    let id = phone.send(
        "watch_thread",
        json!({"thread": thread.id(), "after": watched.cursor}),
    );
    phone.reply(&id);
    watched.id = id.clone();
    let missed = phone.find(|m| m["watch"] == id.as_str());
    assert_eq!(missed["type"], "changes", "{missed}");
    watched.apply(&missed);
    let fresh = phone.watch_thread(thread.id(), None);
    assert_eq!(watched.turns, fresh.turns);
}

#[test]
fn a_phone_that_was_away_for_a_long_stream_catches_up() {
    let computer = Computer::new(&replay(&long_reply(2500, 0), &[(" second (", "go")]));
    let (mut phone, keys) = computer.pair();
    let thread = computer.thread();
    let mut watched = phone.watch_thread(thread.id(), None);
    phone.result(
        "send_prompt",
        prompt(thread.id(), "What is a git worktree?"),
    );
    watched.until(&mut phone, |w| w.text().contains("lets you"));
    drop(phone);
    computer.release("go");
    finish(&thread);
    let mut phone = computer.sign_in(&keys);
    let back = resumed(&mut phone, thread.id(), &watched);
    assert_eq!(back.kinds[0], "changes");
    assert_eq!(back.turns, phone.watch_thread(thread.id(), None).turns);
}

/// The phone's copy after it watches again from where it was.
fn resumed(phone: &mut Phone, thread: &str, before: &Watched) -> Watched {
    let fields = json!({"thread": thread, "after": before.cursor});
    let id = phone.send("watch_thread", fields);
    phone.reply(&id);
    let mut watched = Watched {
        id,
        kinds: Vec::new(),
        status: Value::Null,
        ..before.clone()
    };
    watched.until(phone, |w| !w.status.is_null());
    watched
}

/// A Claude that makes one call, waits for `go`, makes the rest and finishes.
/// Each call has an input and an output of this many bytes.
fn calls(sizes: &[usize]) -> String {
    let say = |line: Value| format!("printf '%s\\n' '{line}'\n");
    let init =
        json!({"type": "system", "subtype": "init", "session_id": "s", "model": "m", "cwd": "/"});
    let mut script = String::from("#!/bin/sh\nset -eu\nIFS= read -r line\n") + &say(init);
    for (index, size) in sizes.iter().enumerate() {
        if index == 1 {
            script += &format!("{}\n", globe_testing::until("go"));
        }
        let (id, text) = (format!("call-{index}"), "x".repeat(*size));
        let call = json!({"type": "tool_use", "id": id, "name": "Bash"});
        script += &say(
            json!({"type": "stream_event", "api_message_id": "message-1", "event":
            {"type": "content_block_start", "index": index, "content_block": call}}),
        );
        let whole = json!({"type": "tool_use", "id": id, "name": "Bash",
            "input": {"command": text}});
        script += &say(json!({"type": "assistant",
            "message": {"id": "message-1", "content": [whole]}}));
        let result = json!({"type": "tool_result", "tool_use_id": id, "content": text,
            "is_error": false});
        script += &say(json!({"type": "user", "message": {"content": [result]}}));
    }
    script + &say(json!({"type": "result", "subtype": "success", "is_error": false}))
}

/// What a phone gets that left after the first of these calls and came back
/// after the last, and what a new watch gets.
fn away_during(sizes: &[usize]) -> (Watched, Watched) {
    let computer = Computer::new(&calls(sizes));
    let (mut phone, keys) = computer.pair();
    let thread = computer.thread();
    let mut watched = phone.watch_thread(thread.id(), None);
    phone.result("send_prompt", prompt(thread.id(), "Run them"));
    watched.until(&mut phone, |w| w.items().any(|i| i["state"] == "done"));
    drop(phone);
    computer.release("go");
    finish(&thread);
    let mut phone = computer.sign_in(&keys);
    let back = resumed(&mut phone, thread.id(), &watched);
    (back, phone.watch_thread(thread.id(), None))
}

#[test]
fn one_long_output_does_not_make_a_phone_start_over() {
    let (back, fresh) = away_during(&[10, 2 << 20]);
    assert_eq!(back.kinds[0], "changes");
    assert_eq!(back.turns, fresh.turns);
}

#[test]
fn a_phone_that_missed_more_than_a_page_gets_the_page() {
    let (back, fresh) = away_during(&[3000; 60]);
    assert_eq!(back.kinds[0], "snapshot");
    assert_eq!(back.turns, fresh.turns);
    // The turn is over a page on its own, so its older calls are shortened.
    let calls: Vec<_> = back.items().collect();
    assert_eq!(calls.len(), 60);
    let text = |call: &Value, field: &str| call[field].as_str().unwrap().len();
    assert_eq!(text(calls[59], "input"), 3000);
    assert_eq!(text(calls[59], "output"), 3000);
    assert_eq!(calls[59]["shortened"], false);
    assert!(text(calls[0], "input") <= 256);
    assert!(text(calls[0], "output") <= 256);
    assert_eq!(calls[0]["shortened"], true);
    let size = Value::from(back.turns.clone()).to_string().len();
    assert!(size < 100 * 1024, "{size}");
}

#[test]
fn a_phone_that_comes_back_too_late_gets_the_thread_again() {
    let computer = Computer::new(&replay(&long_reply(2500, 500), &[(" second (", "go")]));
    let (mut phone, keys) = computer.pair();
    let thread = computer.thread();
    let mut watched = phone.watch_thread(thread.id(), None);
    phone.result(
        "send_prompt",
        prompt(thread.id(), "What is a git worktree?"),
    );
    watched.until(&mut phone, |w| w.text().contains("lets you"));
    drop(phone);
    computer.release("go");
    finish(&thread);
    let mut phone = computer.sign_in(&keys);
    let back = phone.watch_thread(thread.id(), Some(&watched.cursor));
    // More text passed meanwhile than the host keeps.
    assert_eq!(back.kinds[0], "snapshot");
    assert!(back.text().starts_with("A git worktree is a feature"));
    assert!(back.finished(1), "{:?}", back.turns);
}

#[test]
fn a_bookmark_from_before_a_restart_gets_the_thread_again() {
    let mut computer = Computer::new(&replay(TEXT, &[]));
    let (mut phone, keys) = computer.pair();
    let thread = computer.thread().id().to_owned();
    let mut watched = phone.watch_thread(&thread, None);
    phone.result("send_prompt", prompt(&thread, "What is a git worktree?"));
    watched.until(&mut phone, |w| w.finished(1));
    computer.restart();
    let mut phone = computer.sign_in(&keys);
    let back = phone.watch_thread(&thread, Some(&watched.cursor));
    assert_eq!(back.kinds[0], "snapshot");
    assert_eq!(back.turns, watched.turns);
}

#[test]
fn a_phone_that_stops_reading_holds_nothing_up_and_is_dropped() {
    let computer = Computer::new(&flood());
    let (mut slow, keys) = computer.pair();
    let thread = computer.thread();
    slow.watch_thread(thread.id(), None);
    let mut other = computer.sign_in(&keys);
    let ended = computer.listener().ended();
    other.result("send_prompt", prompt(thread.id(), "Say a lot"));
    common::finish_with_pings(thread, &mut other, globe_protocol::limits::PING_INTERVAL);
    // Longer than the largest message may take, which ends both: one is still
    // being written to, and the other has been silent.
    // Either can begin to wait only after the clock has moved, so it moves again.
    let mut open = 2;
    while open > 0 {
        computer
            .listener()
            .advance(Duration::from_secs(10 + 21 * 1024 / 32));
        std::thread::sleep(Duration::from_millis(20));
        while ended.try_recv().is_ok() {
            open -= 1;
        }
    }
    assert_eq!(computer.listener().connections(), 0);
}

#[test]
fn a_phone_starts_a_thread_in_its_own_worktree_with_its_permissions() {
    let text = TEXT.replace(
        r#""permissionMode": "default""#,
        r#""permissionMode": "auto""#,
    );
    let record =
        "#!/bin/sh\nset -eu\npwd >> '@DIR@/ran-in'\nprintf '%s\\n' \"$*\" >> '@DIR@/args'\n";
    let script = replay(&text, &[]).replacen("#!/bin/sh\nset -eu\n", record, 1);
    let computer = Computer::new(&script);
    git(&computer.project(), &["init", "-b", "main"]);
    git(
        &computer.project(),
        &["commit", "--allow-empty", "-m", "Base"],
    );
    let (mut phone, _) = computer.pair();
    let auto = json!({"model": {"provider": "claude"}, "permissions": "auto"});
    let space = computer.space();
    let fields = json!({"space": space, "text": "What is a git worktree?", "settings": auto});
    let started = phone.result("start_thread", fields);
    let thread = started["thread"].as_str().unwrap().to_owned();
    let mut watched = phone.watch_thread(&thread, None);
    watched.until(&mut phone, |w| w.finished(1));
    assert_eq!(watched.status["settings"]["permissions"], "auto");
    assert!(computer.written("args").contains("--permission-mode auto"));
    let ran_in = computer.written("ran-in");
    assert!(!ran_in.trim().is_empty());
    assert_ne!(ran_in.trim(), computer.project().display().to_string());
    let handle = computer.engine.thread(&thread).unwrap();
    let branch = handle.read(|t| t.record().worktree().map(|tree| tree.branch.clone()));
    assert!(branch.is_some_and(|branch| branch != "main"));

    // The phone last saw other permissions than the thread has now.
    let stale = prompt(&thread, "And a submodule?");
    assert_eq!(phone.refused("send_prompt", stale), "settings_changed");
}

#[test]
fn a_long_thread_comes_in_pages() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let mut record = Record::new(computer.project());
    for i in 1..=45 {
        record
            .session
            .import_exchange(format!("Question {i}"), format!("Answer {i}"));
    }
    let thread = computer.engine.adopt(record, Default::default());
    let (mut phone, _) = computer.pair();
    let watched = phone.watch_thread(thread.id(), None);
    assert_eq!(ids(&watched.turns), ("26".into(), "45".into()));
    assert!(watched.earlier);
    let mut earlier = |before: &str| {
        let fields = json!({"thread": thread.id(), "before": before});
        phone.result("load_earlier", fields)
    };
    let second = earlier("26");
    assert_eq!(second["kind"], "earlier_turns");
    assert_eq!(second["earlier"], true);
    let turns = second["turns"].as_array().unwrap();
    assert_eq!(ids(turns), ("6".into(), "25".into()));
    assert_eq!(turns[0]["prompt"], "Question 6");
    let first = earlier("6");
    assert_eq!(first["earlier"], false);
    assert_eq!(
        ids(first["turns"].as_array().unwrap()),
        ("1".into(), "5".into())
    );
    let fields = json!({"thread": thread.id(), "before": "99"});
    assert_eq!(phone.refused("load_earlier", fields), "not_found");
    let fields = json!({"thread": "no-such-thread"});
    assert_eq!(phone.refused("watch_thread", fields), "not_found");
}

#[test]
fn a_page_ends_at_its_size_but_always_has_a_turn() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let mut record = Record::new(computer.project());
    // Two of the small ones fit in a page of 64 KiB. The last is over it alone.
    for (i, kib) in [25, 25, 25, 25, 75].into_iter().enumerate() {
        let question = format!("Question {}", i + 1);
        record
            .session
            .import_exchange(question, "x".repeat(kib * 1024));
    }
    let thread = computer.engine.adopt(record, Default::default());
    let (mut phone, _) = computer.pair();
    let watched = phone.watch_thread(thread.id(), None);
    assert_eq!(ids(&watched.turns), ("5".into(), "5".into()));
    assert!(watched.earlier);
    let mut earlier = |before: &str| {
        let fields = json!({"thread": thread.id(), "before": before});
        let page = phone.result("load_earlier", fields);
        let turns = page["turns"].as_array().unwrap();
        (ids(turns), page["earlier"] == true)
    };
    assert_eq!(earlier("5"), (("3".into(), "4".into()), true));
    assert_eq!(earlier("3"), (("1".into(), "2".into()), false));
}

/// The first and last turn of a page.
fn ids(turns: &[Value]) -> (String, String) {
    let id = |turn: &Value| turn["id"].as_str().unwrap().to_owned();
    (id(&turns[0]), id(&turns[turns.len() - 1]))
}

/// A fake `codex app-server` that asks a question and for a permission, takes
/// the next prompt, and is stopped during it.
fn codex() -> String {
    r#"#!/bin/sh
set -eu
[ "$*" = 'app-server --listen stdio://' ]
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
echo '{"id":0,"result":{"userAgent":"codex"}}'
recv
recv
printf '{"id":1,"result":{"thread":{"id":"thread"},"model":"test-model","modelProvider":"openai","cwd":"%s","sandbox":{"type":"readOnly"},"approvalPolicy":"untrusted","approvalsReviewer":"user"}}\n' "$(pwd -P)"
recv
echo '{"id":2,"result":{"turn":{"id":"t","status":"inProgress"}}}'
echo '{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"t","status":"inProgress"}}}'
echo '{"id":9,"method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"t","itemId":"q","questions":[{"id":"q1","question":"Color?","header":"Color","options":[{"label":"Blue","description":"Calm"},{"label":"Red","description":"Loud"}]},{"id":"q2","question":"Notes?","header":"Notes","isOther":true}]}}'
recv
echo '{"method":"item/started","params":{"threadId":"thread","turnId":"t","item":{"type":"commandExecution","id":"cmd","command":"cargo test","cwd":"/tmp"}}}'
echo '{"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"t","itemId":"cmd"}}'
recv
echo '{"method":"serverRequest/resolved","params":{"threadId":"thread","requestId":7}}'
echo '{"method":"item/completed","params":{"threadId":"thread","turnId":"t","item":{"type":"commandExecution","id":"cmd","command":"cargo test","cwd":"/tmp","status":"declined","aggregatedOutput":""}}}'
echo '{"method":"item/started","params":{"threadId":"thread","turnId":"t","item":{"type":"agentMessage","id":"a","text":""}}}'
echo '{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"t","itemId":"a","delta":"Understood."}}'
echo '{"method":"item/completed","params":{"threadId":"thread","turnId":"t","item":{"type":"agentMessage","id":"a","text":"Understood."}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
recv
echo '{"id":3,"result":{"turn":{"id":"next","status":"inProgress"}}}'
echo '{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"next","status":"inProgress"}}}'
echo '{"method":"item/started","params":{"threadId":"thread","turnId":"next","item":{"type":"commandExecution","id":"slow","command":"sleep 60","cwd":"/tmp"}}}'
recv
echo '{"id":4,"result":{}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"next","status":"interrupted"}}}'
"#
    .into()
}

#[test]
fn a_phone_drives_codex() {
    let computer = Computer::new(&codex());
    let (mut phone, _) = computer.pair();
    let settings = json!({
        "model": {"provider": "codex", "id": "test-model"},
        "permissions": "manual",
    });
    let space = computer.space();
    let fields = json!({"space": space, "text": "Run the tests", "settings": settings});
    let started = phone.result("start_thread", fields);
    let thread = started["thread"].as_str().unwrap().to_owned();
    let mut watched = phone.watch_thread(&thread, None);

    let question = watched.request(&mut phone);
    assert_eq!(question["kind"], "question");
    assert_eq!(question["questions"][0]["options"][1]["label"], "Red");
    assert!(
        question["questions"][0]
            .get("allow_custom_answer")
            .is_none()
    );
    assert_eq!(question["questions"][1]["allow_custom_answer"], true);
    assert_eq!(question["questions"][1]["options"], json!([]));
    for invalid in [
        json!([["Blue"]]),
        json!([["Unlisted"], ["Notes"]]),
        json!([["Blue", "Red"], ["Notes"]]),
        json!([["Blue"], ["  "]]),
        json!([["Blue"], ["a", "b"]]),
        json!([["Blue"], ["bad\0input"]]),
    ] {
        let choices = json!({"kind": "choices", "choices": invalid});
        assert_eq!(
            phone.refused("answer", answer(&thread, &question, choices)),
            "invalid_message"
        );
    }
    let choices = json!({"kind": "choices", "choices": [["Blue"], ["Try teal, too."]]});
    phone.result("answer", answer(&thread, &question, choices));

    watched.until(&mut phone, |w| {
        w.status["requests"][0]["kind"] == "permission"
    });
    let request = watched.status["requests"][0].clone();
    assert_eq!(request["deny_text"], "queued");
    assert_eq!(request["input"]["command"], "cargo test");
    let deny = json!({"kind": "deny", "message": "Only the theme tests."});
    phone.result("answer", answer(&thread, &request, deny));

    // Codex takes no words with a no, so they run as the next prompt.
    watched.until(&mut phone, |w| {
        w.turns.len() == 2 && w.status["state"] == "running"
    });
    assert_eq!(watched.turns[1]["prompt"], "Only the theme tests.");
    assert_eq!(watched.turns[0]["state"], "completed");
    assert_eq!(watched.text(), "Understood.");
    watched.until(&mut phone, |w| {
        w.items().any(|item| item["input"] == "sleep 60")
    });
    phone.result("stop", json!({"thread": thread, "turn": "2"}));
    watched.until(&mut phone, |w| w.finished(2));
    assert_eq!(watched.turns[1]["state"], "interrupted");
    // A call that never got its result says so, not that it still runs.
    let cut = watched.items().find(|item| item["input"] == "sleep 60");
    assert_eq!(cut.unwrap()["state"], "aborted");

    let received = computer.received();
    assert!(
        received.contains(r#""q1":{"answers":["Blue"]}"#),
        "{received}"
    );
    assert!(
        received.contains(r#""q2":{"answers":["Try teal, too."]}"#),
        "{received}"
    );
    assert!(received.contains(r#""decision":"decline""#), "{received}");
    assert!(received.contains("turn/interrupt"), "{received}");
}

fn entries(watched: &Watched) -> Vec<(String, String)> {
    let prompts = watched.status["queue"]["prompts"].as_array().unwrap();
    let word = |value: &Value| value.as_str().unwrap().to_owned();
    prompts
        .iter()
        .map(|next| (word(&next["entry"]), word(&next["text"])))
        .collect()
}

#[test]
fn a_paused_queue_is_edited_and_goes_on_from_afar() {
    let mut computer = Computer::new(&replay(TEXT, &[(" second (", "go")]));
    let (mut phone, keys) = computer.pair();
    let thread = computer.thread().id().to_owned();
    let mut watched = phone.watch_thread(&thread, None);
    phone.result("send_prompt", prompt(&thread, "First."));
    watched.until(&mut phone, |w| w.text().contains("lets you"));
    // Two from the window, with the same words, and one from the phone.
    let there = computer.engine.thread(&thread).unwrap();
    for _ in 0..2 {
        there.desk(Action::Enqueue("Again.".into())).unwrap();
    }
    phone.result("send_prompt", prompt(&thread, "Last."));
    watched.until(&mut phone, |w| entries(w).len() == 3);
    let before = entries(&watched);
    drop(there);

    // Globe quits, and the names stay.
    computer.restart();
    let mut phone = computer.sign_in(&keys);
    let mut watched = phone.watch_thread(&thread, None);
    assert_eq!(watched.status["queue"]["paused"], true);
    assert_eq!(entries(&watched), before);
    let entry = |at: usize| json!({"thread": thread, "entry": before[at].0});

    // Only the next one starts the queue.
    assert_eq!(phone.refused("resume_queue", entry(1)), "not_found");
    let id = "33333333-3333-4333-8333-333333333333";
    phone.send_as(id, "remove_queued", entry(1));
    let first = phone.reply(id);
    assert_eq!(first["result"]["kind"], "done", "{first}");
    watched.until(&mut phone, |w| entries(w).len() == 2);
    assert_eq!(entries(&watched), [before[0].clone(), before[2].clone()]);
    // The same change again, and a question about it, do nothing more.
    phone.send_as(id, "remove_queued", entry(1));
    assert_eq!(phone.reply(id), first);
    let outcome = phone.result("outcome", json!({"of": id}));
    assert_eq!(outcome["result"]["kind"], "done");
    assert_eq!(phone.refused("remove_queued", entry(1)), "not_found");
    assert_eq!(entries(&watched).len(), 2);

    phone.result("remove_queued", entry(2));
    computer.release("go");
    assert_eq!(phone.result("resume_queue", entry(0))["kind"], "done");
    watched.until(&mut phone, |w| {
        w.finished(2) && entries(w).is_empty() && w.status["state"] == "done"
    });
    assert_eq!(watched.turns[1]["prompt"], "Again.");
    // A late press doesn't start anything else.
    assert_eq!(phone.refused("resume_queue", entry(0)), "not_found");
}

#[test]
fn a_thread_is_organized_from_afar() {
    let computer = Computer::new(&replay(TEXT, &[(" second (", "go")]));
    let (mut phone, thread, mut watched) = watching(&computer);
    let set = |field: &str, on: bool| json!({"thread": thread, field: on});
    let said = |phone: &mut Phone, op: &str, fields: Value| {
        phone.ask(op, fields)["error"]["message"].clone()
    };
    let there = computer.engine.thread(&thread).unwrap();
    let is = |wanted: [bool; 2]| {
        let shown = there.read(|t| (t.summary().pinned, t.settled()));
        assert_eq!(<[bool; 2]>::from(shown), wanted);
    };
    assert_eq!(
        said(&mut phone, "set_settled", set("settled", true)),
        "This thread has no messages yet."
    );
    phone.result("send_prompt", prompt(&thread, "First."));
    // It still replies.
    assert_eq!(phone.refused("set_settled", set("settled", true)), "busy");
    computer.release("go");
    watched.until(&mut phone, |w| w.finished(1));

    // Saying it twice is saying it once.
    for _ in 0..2 {
        phone.result("set_pinned", set("pinned", true));
        is([true, false]);
    }
    for _ in 0..2 {
        phone.result("set_settled", set("settled", true));
        is([true, true]);
    }
    assert_eq!(
        said(&mut phone, "set_pinned", set("pinned", false)),
        "This thread is settled. Reopen it first."
    );
    phone.result("set_settled", set("settled", false));
    assert_eq!(
        said(&mut phone, "set_archived", set("archived", true)),
        "Archiving is no longer supported. Use Settle instead."
    );
    assert_eq!(
        phone.refused("set_archived", set("archived", false)),
        "failed"
    );
    is([true, false]);
    phone.result("rename", json!({"thread": thread, "title": " Worktrees "}));
    assert_eq!(there.read(|t| t.summary().title.to_string()), "Worktrees");
    let gone = json!({"thread": "nowhere", "title": "Name"});
    assert_eq!(phone.refused("rename", gone), "not_found");
    // Nothing is wrong with its session, and turn 7 never was.
    let fresh = json!({"thread": thread, "turn": "7"});
    assert_eq!(phone.refused("start_fresh", fresh), "failed");
}

/// A thread in a worktree that has every kind of change in it.
fn changed(computer: &Computer) -> (String, PathBuf) {
    let project = computer.project();
    fs::write(project.join("kept.txt"), "one\ntwo\n").unwrap();
    git(&project, &["init", "-b", "main"]);
    git(&project, &["add", "."]);
    git(&project, &["commit", "-m", "Base"]);
    let (thread, root) = computer.branched(Record::new(project));
    fs::write(root.join("kept.txt"), "one\nthree\nfour\n").unwrap();
    fs::write(root.join("icon.png"), b"\x89PNG\0\0").unwrap();
    fs::write(root.join("large.txt"), "A line of text.\n".repeat(60_000)).unwrap();
    (thread.id().to_owned(), root)
}

/// The entry with this path in a list of changes.
fn file<'a>(list: &'a Value, path: &str) -> &'a Value {
    let mut files = list["files"].as_array().unwrap().iter();
    let found = files.find(|file| file["path"] == path);
    found.unwrap_or_else(|| panic!("no {path} in {list}"))
}

#[test]
fn a_phone_reads_what_an_agent_changed() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let (thread, root) = changed(&computer);
    fs::write(root.join("a\nb \u{202e}.txt"), "").unwrap();
    let (mut phone, _) = computer.pair();
    let features = phone.hello["features"].as_array().unwrap();
    assert!(features.contains(&json!("changes")));

    let list = phone.result("list_changes", json!({"thread": thread}));
    assert_eq!(
        (&list["kind"], &list["total"]),
        (&json!("change_list"), &json!(4))
    );
    let kept = file(&list, "kept.txt");
    assert_eq!(
        (&kept["kind"], &kept["area"]),
        (&json!("modified"), &json!("working"))
    );
    assert_eq!((&kept["added"], &kept["removed"]), (&json!(2), &json!(1)));
    let odd = file(&list, "a\u{fffd}b \u{fffd}.txt");
    let mut read = |change: &Value| {
        let fields = json!({"thread": thread, "change": change["id"]});
        phone.result("read_change", fields)
    };
    let diff = read(kept);
    assert_eq!(diff["kind"], "change_diff");
    let text = diff["diff"].as_str().unwrap();
    assert!(text.ends_with(" one\n-two\n+three\n+four\n"), "{text}");
    assert_eq!((diff.get("cut"), diff.get("binary")), (None, None));
    assert_eq!(read(odd)["kind"], "change_diff");

    let icon = file(&list, "icon.png");
    assert_eq!((&icon["binary"], icon.get("added")), (&json!(true), None));
    assert_eq!(read(icon)["binary"], true);

    let large = read(file(&list, "large.txt"));
    assert_eq!(large["cut"], true);
    let text = large["diff"].as_str().unwrap();
    assert!(text.len() <= 256 * 1024 && text.len() > 255 * 1024);
    assert!(text.ends_with("\n+A line of text.\n"));

    // Nothing but a name from the list finds a file.
    let kept = kept["id"].clone();
    let refused = |phone: &mut Phone, thread: &str, change: &Value| {
        phone.refused("read_change", json!({"thread": thread, "change": change}))
    };
    for path in ["kept.txt", "../kept.txt", "/etc/passwd"] {
        assert_eq!(refused(&mut phone, &thread, &json!(path)), "not_found");
    }
    assert_eq!(refused(&mut phone, "nowhere", &kept), "not_found");
    fs::write(root.join("kept.txt"), "one\ntwo\n").unwrap();
    assert_eq!(refused(&mut phone, &thread, &kept), "not_found");
}

#[test]
fn a_thread_without_a_worktree_has_a_reason_and_no_changes() {
    let computer = Computer::new(&replay(TEXT, &[]));
    git(&computer.project(), &["init", "-b", "main"]);
    let thread = computer.thread();
    let (mut phone, _) = computer.pair();
    let list = phone.ask("list_changes", json!({"thread": thread.id()}));
    assert_eq!(list["error"]["code"], "failed");
    let why = list["error"]["message"].as_str().unwrap();
    assert!(why.starts_with("This thread works in the project's own folder."));
    let fields = json!({"thread": thread.id(), "change": "anything"});
    assert_eq!(phone.refused("read_change", fields), "failed");
}

#[test]
fn a_long_list_of_changes_ends_and_says_how_many_there_are() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let (thread, root) = changed(&computer);
    for i in 0..600 {
        fs::write(root.join(format!("new-{i}")), "").unwrap();
    }
    let (mut phone, _) = computer.pair();
    let list = phone.result("list_changes", json!({"thread": thread}));
    assert_eq!(list["files"].as_array().unwrap().len(), 500);
    assert_eq!(list["total"], 603);
}

/// What Git itself would run for the repository is covered in `globe-core`.
/// Here, that a phone's way there is the guarded one.
#[test]
fn a_phone_makes_the_repository_run_nothing() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let (thread, root) = changed(&computer);
    let ran = root.join("ran");
    let filter = format!("touch '{}'; cat", ran.display());
    fs::write(root.join(".gitattributes"), "*.txt filter=mark\n").unwrap();
    git(&root, &["config", "filter.mark.clean", &filter]);
    let (mut phone, _) = computer.pair();
    let list = phone.result("list_changes", json!({"thread": thread}));
    for change in list["files"].as_array().unwrap() {
        let fields = json!({"thread": thread, "change": change["id"]});
        phone.result("read_change", fields);
    }
    assert!(!ran.exists());
    git(&root, &["add", "."]);
    assert!(
        ran.exists(),
        "the filter does nothing, so this proves nothing"
    );
}

#[test]
fn a_connection_answers_while_it_reads_changes() {
    let computer = Computer::new(&replay(TEXT, &[]));
    let (thread, _) = changed(&computer);
    let (mut phone, _) = computer.pair();
    // One after the other, in the order asked.
    let asked: Vec<_> = (0..4)
        .map(|_| phone.send("list_changes", json!({"thread": thread})))
        .collect();
    phone.result("ping", Value::Null);
    for id in asked {
        let reply = phone.find(|m| m["type"] == "reply");
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["kind"], "change_list");
    }
}
