//! What the client does when the connection or the computer misbehaves. The
//! test's clock is the only one, so nothing here waits.

#![allow(clippy::unwrap_used)]

mod common;

use common::{Tested, hello, key, text};
use globe_client::{Auth, Outcome, Reach, Told, Why, limits, new_id};
use globe_protocol::{
    ErrorCode, MessageId, Op, Settings, Side, ThreadId,
    limits::{PROMPT_BYTES, SILENCE_LIMIT, WATCHES},
};
use serde_json::{Value, json};
use std::time::Duration;

fn settings() -> Value {
    json!({"model": {"provider": "claude"}, "permissions": "manual"})
}

fn prompt(words: &str) -> Op {
    let settings: Settings = serde_json::from_value(settings()).unwrap();
    Op::SendPrompt {
        thread: text("thread-1"),
        text: words.into(),
        seen: settings.clone(),
        settings,
    }
}

fn status(queue: &[&MessageId]) -> Value {
    let queue: Vec<Value> = queue
        .iter()
        .map(|id| json!({"id": id, "text": "Go on."}))
        .collect();
    json!({"state": "running", "requests": [], "settings": settings(), "unread": false,
        "queue": {"paused": false, "prompts": queue}})
}

fn turn(id: &str) -> Value {
    json!({"id": id, "prompt": "Hello.", "state": "completed", "items": []})
}

fn append(watch: &Value, seq: u64, words: &str) -> Value {
    let change = json!({"change": "append", "turn": "1", "item": "1", "text": words});
    json!({"type": "changes", "watch": watch["id"], "cursor": {"run": "run-1", "seq": seq},
        "changes": [change]})
}

fn snapshot(watch: &Value, seq: u64, turns: Value, earlier: bool) -> Value {
    json!({"type": "snapshot", "watch": watch["id"], "cursor": {"run": "run-1", "seq": seq},
        "turns": turns, "earlier": earlier})
}

/// Watches a thread with this name and gives it one turn.
fn open(tested: &mut Tested, name: &str) -> Value {
    tested.client.watch(text(name));
    let watch = tested.next_sent("watch_thread");
    tested.done(&watch);
    let item = json!({"id": "1", "kind": "text", "text": "", "state": "streaming"});
    let mut turn = turn("1");
    turn["items"] = json!([item]);
    tested.hear(snapshot(&watch, 1, json!([turn]), false));
    watch
}

fn words(tested: &Tested, thread: &str) -> String {
    let turns = &tested.copies[&text::<ThreadId>(thread)];
    let turn = serde_json::to_value(turns.last().unwrap()).unwrap();
    turn["items"][0]["text"].as_str().unwrap().into()
}

// Sending

#[test]
fn a_prompt_without_a_connection_is_not_kept_for_later() {
    let mut tested = Tested::connected();
    tested.close();
    let id = new_id();
    tested.client.change(id.clone(), prompt("Hello."));
    tested.settle();
    assert_eq!(tested.outcome(&id), Some(&Outcome::NotSent));
    tested.reconnect();
    assert!(!tested.has_sent("send_prompt") && !tested.has_sent("outcome"));
}

#[test]
fn a_lost_reply_is_looked_up_and_the_prompt_is_not_repeated() {
    let mut tested = Tested::connected();
    let id = new_id();
    tested.client.change(id.clone(), prompt("Hello."));
    let sent = tested.next_sent("send_prompt");
    tested.close();
    assert_eq!(tested.outcome(&id), None);
    // The lookup is lost too.
    tested.reconnect();
    tested.next_sent("outcome");
    tested.close();
    tested.reconnect();
    assert!(!tested.has_sent("send_prompt"), "it was sent twice");
    let ask = tested.next_sent("outcome");
    assert_eq!(ask["of"], sent["id"]);
    let started = json!({"kind": "started"});
    tested.result(&ask, json!({"kind": "outcome", "result": started}));
    assert_eq!(tested.outcome(&id), Some(&Outcome::Started));
    tested.close();
    tested.reconnect();
    assert!(!tested.has_sent("outcome"), "it asks although it knows");
}

#[test]
fn an_unknown_result_keeps_its_id_until_a_turn_shows_it() {
    let mut tested = Tested::connected();
    let watch = open(&mut tested, "thread-1");
    let id = new_id();
    tested.client.change(id.clone(), prompt("Hello."));
    tested.close();
    tested.reconnect();
    let ask = tested.next_sent("outcome");
    tested.error(&ask, "outcome_unknown");
    assert_eq!(tested.outcome(&id), Some(&Outcome::Unknown));
    let again = tested.next_sent("watch_thread");
    assert_ne!(again["id"], watch["id"]);
    // The computer lost its answers when it quit, but it had saved the turn.
    let mut shown = turn("2");
    shown["prompt_id"] = id.as_str().into();
    tested.hear(snapshot(&again, 1, json!([shown]), false));
    assert_eq!(tested.outcome(&id), Some(&Outcome::Ran));
}

#[test]
fn a_busy_computer_is_asked_again_and_a_new_prompt_is_not() {
    let mut tested = Tested::connected();
    let fresh = new_id();
    tested.client.change(fresh.clone(), prompt("Hello."));
    let sent = tested.next_sent("send_prompt");
    tested.error(&sent, "busy");
    assert!(
        matches!(tested.outcome(&fresh), Some(Outcome::Refused(e)) if e.code == ErrorCode::Busy)
    );

    // One that went out before may have run, whatever a computer that still
    // reads its threads says.
    let id = new_id();
    tested.client.change(id.clone(), prompt("Hello."));
    tested.close();
    tested.reconnect();
    for _ in 0..3 {
        let ask = tested.next_sent("outcome");
        tested.error(&ask, "busy");
        assert_eq!(tested.outcome(&id), None);
        tested.wait(Duration::from_secs(5));
    }
    let ask = tested.next_sent("outcome");
    let queued = json!({"kind": "queued"});
    tested.result(&ask, json!({"kind": "outcome", "result": queued}));
    assert_eq!(tested.outcome(&id), Some(&Outcome::Queued));
}

#[test]
fn a_mixed_question_and_desktop_permissions_survive_a_v1_update() {
    let mut tested = Tested::connected();
    let thread = text::<ThreadId>("thread-1");
    let watch = open(&mut tested, thread.as_str());
    let mut current = status(&[]);
    current["state"] = json!("waiting");
    current["desktop_mode"] = json!("plan");
    current["running_desktop_mode"] = json!("edits");
    current["running_permissions"] = json!("manual");
    current["requests"] = json!([{
        "id": "q", "deny_text": "queued", "kind": "question", "questions": [
            {"text": "Color?", "options": [{"label": "Blue"}], "multi_select": false},
            {"text": "Notes?", "options": [], "multi_select": false, "allow_custom_answer": true}
        ]
    }]);
    tested.hear(json!({"type": "status", "watch": watch["id"], "status": current}));
    assert_eq!(
        serde_json::to_value(&tested.status[&thread]).unwrap(),
        current
    );
    let op = json!({"op": "answer", "thread": thread, "request": "q",
        "answer": {"kind": "choices", "choices": [["Blue"], ["Try teal."]]}});
    let id = new_id();
    tested
        .client
        .change(id.clone(), serde_json::from_value(op.clone()).unwrap());
    let mut sent = tested.next_sent("answer");
    assert_eq!(sent["id"], id.as_str());
    sent.as_object_mut().unwrap().remove("id");
    assert_eq!(sent, op);
}

#[test]
fn a_queued_prompt_has_run_once_it_left_the_queue() {
    let mut tested = Tested::connected();
    let watch = open(&mut tested, "thread-1");
    let id = new_id();
    tested.client.change(id.clone(), prompt("Go on."));
    let sent = tested.next_sent("send_prompt");
    tested.result(&sent, json!({"kind": "queued"}));
    let push = |queue: &[&MessageId]| json!({"type": "status", "watch": watch["id"], "status": status(queue)});
    // An older status, from before the prompt arrived, proves nothing.
    tested.hear(push(&[]));
    assert_eq!(tested.outcome(&id), Some(&Outcome::Queued));
    tested.hear(push(&[&id]));
    tested.hear(push(&[]));
    assert_eq!(tested.outcome(&id), Some(&Outcome::Ran));
}

#[test]
fn a_queued_prompt_without_a_record_may_have_run() {
    let mut tested = Tested::connected();
    let id = new_id();
    tested.client.change(id.clone(), prompt("Go on."));
    let sent = tested.next_sent("send_prompt");
    tested.result(&sent, json!({"kind": "queued"}));
    tested.close();
    tested.reconnect();
    let ask = tested.next_sent("outcome");
    tested.error(&ask, "outcome_unknown");
    assert_eq!(tested.outcome(&id), Some(&Outcome::Unknown));
}

#[test]
fn a_prompt_over_the_limit_never_leaves() {
    let mut tested = Tested::connected();
    let id = new_id();
    tested
        .client
        .change(id.clone(), prompt(&"a".repeat(PROMPT_BYTES + 1)));
    assert!(!tested.has_sent("send_prompt"));
    assert!(
        matches!(tested.outcome(&id), Some(Outcome::Refused(e)) if e.code == ErrorCode::TooLarge)
    );
    // Escaped, this one is too large as a message.
    let id = new_id();
    tested
        .client
        .change(id.clone(), prompt(&"\u{1}".repeat(PROMPT_BYTES)));
    assert!(!tested.has_sent("send_prompt"));
    assert!(
        matches!(tested.outcome(&id), Some(Outcome::Refused(e)) if e.code == ErrorCode::TooLarge)
    );
}

// Connecting

#[test]
fn a_computer_that_never_answers_is_tried_less_and_less() {
    let mut tested = Tested::new(Auth::Channel);
    tested.client.retry(tested.now);
    tested.settle();
    let mut waits = Vec::new();
    for tries in 1..=14 {
        assert_eq!(tested.opened, tries);
        tested.wait(limits::OPEN);
        assert_eq!(tested.closed, tries);
        let Reach::Waiting(until) = tested.reach else {
            panic!("{:?}", tested.reach);
        };
        waits.push(until - tested.now);
        tested.wait(until - tested.now);
    }
    assert!(waits[0] <= limits::FIRST_RETRY * 2, "{waits:?}");
    assert!(waits[13] >= limits::LONGEST_RETRY / 2, "{waits:?}");
    assert!(waits.iter().all(|wait| *wait <= limits::LONGEST_RETRY));
    // The user asks, so it is tried at once.
    tested.wait(limits::OPEN);
    let opened = tested.opened;
    tested.client.retry(tested.now);
    tested.settle();
    assert_eq!(tested.opened, opened + 1);
}

#[test]
fn silence_ends_a_connection_and_a_quick_try_follows() {
    let mut tested = Tested::connected();
    tested.wait(SILENCE_LIMIT - Duration::from_millis(1));
    assert_eq!(tested.reach, Reach::Connected);
    assert!(tested.has_sent("ping"));
    tested.wait(Duration::from_millis(1));
    assert_eq!(tested.closed, 1);
    tested.wait(limits::QUICK_RETRY);
    assert_eq!(tested.opened, 2);
    // Anything it says shows that it is there.
    tested.hear(hello());
    for _ in 0..10 {
        tested.wait(Duration::from_secs(10));
        tested.hear(json!({"type": "something new"}));
    }
    assert_eq!(tested.reach, Reach::Connected);
}

#[test]
fn sealed_pieces_keep_a_connection_alive_between_whole_messages() {
    let mut tested = Tested::connected();
    for _ in 0..3 {
        tested.wait(Duration::from_secs(10));
        assert_eq!(tested.reach, Reach::Connected);
        tested.client.heard(tested.now);
    }
    tested.wait(SILENCE_LIMIT);
    assert!(matches!(tested.reach, Reach::Waiting(_)));
}

#[test]
fn a_computer_that_drops_every_connection_is_not_hammered() {
    let mut tested = Tested::connected();
    let start = tested.now;
    for _ in 0..12 {
        tested.close();
        tested.reconnect();
    }
    assert!(tested.now - start > Duration::from_secs(300));
}

#[test]
fn a_computer_with_a_newer_protocol_says_who_updates() {
    let mut newer = hello();
    newer["protocol"] = json!({"min": 2, "max": 3});
    let mut tested = Tested::new(Auth::Channel);
    tested.client.retry(tested.now);
    tested.hear(newer);
    assert_eq!(tested.reach, Reach::Refused(Why::Update(Side::App)));
    assert!(tested.client.deadline().is_none() && tested.sent.is_empty());
    // It still speaks the old one, so nothing changes.
    let mut both = hello();
    both["protocol"] = json!({"min": 1, "max": 3});
    both["features"] = json!(["something-new"]);
    tested.client.retry(tested.now);
    tested.hear(both);
    assert_eq!(tested.reach, Reach::Connected);
}

#[test]
fn another_computer_never_sees_the_key() {
    let mut other = hello();
    other["host"]["id"] = "host-other".into();
    let mut tested = Tested::new(key());
    tested.client.retry(tested.now);
    tested.hear(other);
    assert_eq!(tested.reach, Reach::Refused(Why::WrongComputer));
    assert!(tested.sent.is_empty());
}

#[test]
fn a_look_only_asks_who_is_there() {
    let mut tested = Tested::new(Auth::Look);
    tested.client.retry(tested.now);
    tested.hear(hello());
    assert!(matches!(&tested.others[..], [Told::Found(host)] if host.name == "Studio computer"));
    assert!(tested.sent.is_empty());
    assert_eq!(tested.closed, 1);
}

#[test]
fn pairing_is_not_tried_twice() {
    let mut tested = Tested::new(Auth::Pair {
        host: text("host-7f3a9c"),
        code: text("ABCD2345EFGH"),
        name: "Desk".into(),
    });
    tested.client.retry(tested.now);
    tested.hear(hello());
    tested.next_sent("pair");
    tested.close();
    assert_eq!(tested.reach, Reach::Refused(Why::PairingLost));
    assert_eq!(tested.client.deadline(), None);
}

// Watching

#[test]
fn a_watch_goes_on_where_the_copy_ends() {
    let mut tested = Tested::connected();
    let watch = open(&mut tested, "thread-1");
    tested.hear(append(&watch, 2, "One, "));
    tested.close();
    // Late words of the old watch are nobody's.
    tested.reconnect();
    let again = tested.next_sent("watch_thread");
    assert_eq!(again["after"], json!({"run": "run-1", "seq": 2}));
    tested.done(&again);
    tested.hear(append(&watch, 3, "lost"));
    tested.hear(append(&again, 3, "two."));
    assert_eq!(words(&tested, "thread-1"), "One, two.");
}

#[test]
fn text_that_does_not_follow_starts_the_copy_over() {
    let mut tested = Tested::connected();
    let mut watch = open(&mut tested, "thread-1");
    tested.hear(append(&watch, 2, "One."));
    // The same place twice would show the text twice.
    tested.hear(append(&watch, 2, "One."));
    assert_eq!(words(&tested, "thread-1"), "One.");
    assert_eq!(tested.next_sent("unwatch")["watch"], watch["id"]);
    for _ in 1..limits::MISFITS {
        watch = tested.next_sent("watch_thread");
        assert!(watch.get("after").is_none(), "{watch}");
        tested.hear(append(&watch, 9, "Rubbish."));
    }
    assert_eq!(tested.reach, Reach::Connected);
    // It never stops, so the connection ends instead of going round.
    let watch = tested.next_sent("watch_thread");
    tested.hear(append(&watch, 9, "Rubbish."));
    assert!(matches!(tested.reach, Reach::Waiting(_)));
}

#[test]
fn the_threads_looked_at_last_are_watched() {
    let mut tested = Tested::connected();
    let threads: Vec<ThreadId> = (0..20).map(|n| text(&format!("thread-{n}"))).collect();
    for thread in &threads {
        tested.client.watch(thread.clone());
    }
    tested.settle();
    let watched = |tested: &Tested| -> Vec<String> {
        let sent = tested.sent.iter();
        sent.filter(|message| message["op"] == "watch_thread")
            .map(|message| message["thread"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(watched(&tested).len(), WATCHES - 1);
    tested.sent.clear();
    // One that is let go makes room for the latest of the others.
    tested.client.unwatch(&threads[0]);
    tested.settle();
    assert_eq!(watched(&tested), ["thread-19"]);
    tested.close();
    tested.sent.clear();
    tested.reconnect();
    let again = watched(&tested);
    assert_eq!(again.len(), WATCHES - 1);
    assert_eq!(again[0], "thread-19");
}

#[test]
fn a_thread_that_cannot_be_shown_is_asked_for_once() {
    let mut tested = Tested::connected();
    tested.client.watch(text("thread-1"));
    // While it reads its threads, it is asked again.
    let watch = tested.next_sent("watch_thread");
    tested.error(&watch, "busy");
    tested.wait(Duration::from_secs(5));
    let watch = tested.next_sent("watch_thread");
    tested.error(&watch, "not_found");
    assert!(matches!(tested.others.last(), Some(Told::NotShown { .. })));
    tested.wait(Duration::from_secs(5));
    assert!(!tested.has_sent("watch_thread"));
}

#[test]
fn an_older_page_goes_only_in_front_of_what_asked_for_it() {
    let mut tested = Tested::connected();
    let thread: ThreadId = text("thread-1");
    tested.client.watch(thread.clone());
    let watch = tested.next_sent("watch_thread");
    tested.done(&watch);
    tested.hear(snapshot(&watch, 1, json!([turn("21")]), true));
    assert!(tested.client.load_earlier(&thread));
    assert!(tested.client.load_earlier(&thread));
    let page = tested.next_sent("load_earlier");
    assert!(!tested.has_sent("load_earlier"), "asked twice");
    // The copy starts over before the page comes.
    tested.hear(snapshot(&watch, 5, json!([turn("41")]), true));
    let turns = json!({"kind": "earlier_turns", "turns": [turn("20")], "earlier": false});
    tested.result(&page, turns.clone());
    assert_eq!(tested.copies[&thread].len(), 1);
    assert!(tested.client.load_earlier(&thread));
    let page = tested.next_sent("load_earlier");
    assert_eq!(page["before"], "41");
    tested.result(&page, turns);
    assert_eq!(tested.copies[&thread].len(), 2);
    assert!(!tested.client.load_earlier(&thread));
}

// What it never trusts

#[test]
fn rubbish_ends_the_connection_and_nothing_else() {
    let deep = "[".repeat(100_000);
    let twice = |kind: &str| {
        let space = json!({"id": "s", "name": "a", "symbol": "a", "colors": ["#000000", "#000000"],
            "model": {"provider": "claude"}});
        let (kind, spaces) = (kind.to_owned(), json!([space, space]));
        json!({"type": kind, "watch": "@LIST@", "spaces": spaces, "threads": []}).to_string()
    };
    let rubbish = [
        String::new(),
        "{".into(),
        "null".into(),
        "\u{0}\u{0}".into(),
        deep,
        hello().to_string(),
        json!({"type": "reply"}).to_string(),
        json!({"type": "snapshot", "watch": "x", "cursor": {"run": "r", "seq": -1}}).to_string(),
        twice("list"),
    ];
    for text in rubbish {
        let mut tested = Tested::connected();
        open(&mut tested, "thread-1");
        tested.close();
        tested.reconnect();
        let list = tested.next_sent("watch_threads")["id"].clone();
        let text = text.replace("@LIST@", list.as_str().unwrap());
        tested.hear_text(&text);
        let start: String = text.chars().take(60).collect();
        assert!(matches!(tested.reach, Reach::Waiting(_)), "{start}");
        // The copy starts over, and the next connection works.
        tested.sent.clear();
        tested.reconnect();
        assert!(tested.next_sent("watch_thread").get("after").is_none());
        assert!(tested.spaces.is_empty());
    }
}

#[test]
fn a_huge_message_is_not_taken_apart() {
    let mut tested = Tested::connected();
    let huge = "a".repeat(100 << 20);
    let start = std::time::Instant::now();
    tested.hear_text(&huge);
    assert!(matches!(tested.reach, Reach::Waiting(_)));
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_thread_without_end_starts_over() {
    let mut tested = Tested::connected();
    let watch = open(&mut tested, "thread-1");
    let part = "a".repeat(limits::MESSAGE_BYTES - 1_000);
    for seq in 2..=6 {
        tested.hear(append(&watch, seq, &part));
        // What it holds is not the client's, and the test needs none of it.
        tested.copies.clear();
        if tested.has_sent("unwatch") {
            let again = tested.next_sent("watch_thread");
            assert!(again.get("after").is_none());
            assert!(seq as usize * limits::MESSAGE_BYTES > limits::THREAD_BYTES);
            return;
        }
    }
    panic!("it never started over");
}

fn turns(count: usize) -> Value {
    (0..count).map(|n| turn(&n.to_string())).collect()
}

/// The window waits while they are taken in.
#[test]
fn a_message_has_only_so_many_turns_and_items() {
    let put = |watch: &Value, count: usize| {
        let change = json!({"change": "put_turn", "turn": turn("1")});
        json!({"type": "changes", "watch": watch["id"], "cursor": {"run": "run-1", "seq": 2},
            "changes": vec![change; count]})
    };
    let items = |watch: &Value, count: usize| {
        let item = json!({"id": "1", "kind": "text", "text": "", "state": "done"});
        let mut turn = turn("1");
        turn["items"] = json!(vec![item; count - 1]);
        snapshot(watch, 2, json!([turn]), false)
    };
    let of_turns = |watch: &Value, count| snapshot(watch, 2, turns(count), false);
    type Message<'a> = &'a dyn Fn(&Value, usize) -> Value;
    let messages: [Message; 3] = [&put, &items, &of_turns];
    for message in messages {
        let mut tested = Tested::connected();
        let watch = open(&mut tested, "thread-1");
        tested.hear(message(&watch, limits::ENTRIES));
        assert_eq!(tested.reach, Reach::Connected);
        let mut tested = Tested::connected();
        let watch = open(&mut tested, "thread-1");
        tested.hear(message(&watch, limits::ENTRIES + 1));
        assert!(matches!(tested.reach, Reach::Waiting(_)));
        assert_eq!(tested.copies[&text::<ThreadId>("thread-1")].len(), 1);
    }

    let mut tested = Tested::connected();
    let watch = open(&mut tested, "thread-1");
    tested.hear(snapshot(&watch, 2, json!([turn("last")]), true));
    assert!(tested.client.load_earlier(&text("thread-1")));
    let asked = tested.next_sent("load_earlier");
    let turns = turns(limits::ENTRIES + 1);
    tested.hear(json!({"type": "reply", "id": asked["id"],
        "result": {"kind": "earlier_turns", "turns": turns, "earlier": false}}));
    assert_eq!(tested.copies[&text::<ThreadId>("thread-1")].len(), 1);
    assert!(tested.earlier, "it can ask again");
}

#[test]
fn a_thread_with_too_many_turns_starts_over_and_a_long_reply_does_not() {
    let mut tested = Tested::connected();
    let watch = open(&mut tested, "thread-1");
    let mut grown = append(&watch, 2, "a");
    grown["changes"] = json!(vec![grown["changes"][0].clone(); limits::ENTRIES]);
    for seq in 2..6 {
        grown["cursor"]["seq"] = json!(seq);
        tested.hear(grown.clone());
    }
    assert!(!tested.has_sent("unwatch"));
    let change = json!({"change": "put_turn", "turn": turn("1")});
    for seq in 6..=8 {
        assert!(!tested.has_sent("unwatch"), "{seq}");
        tested.hear(json!({"type": "changes", "watch": watch["id"],
            "cursor": {"run": "run-1", "seq": seq},
            "changes": vec![change.clone(); limits::ENTRIES]}));
        if tested.has_sent("unwatch") {
            break;
        }
    }
    assert!(tested.next_sent("watch_thread").get("after").is_none());
    assert_eq!(tested.reach, Reach::Connected);
}

#[test]
fn a_queue_the_requests_and_the_models_have_an_end() {
    let mut tested = Tested::connected();
    let watch = open(&mut tested, "thread-1");
    let more = limits::WAITING.max(limits::CHOICES) + 1;
    let prompt = json!({"text": "Go."});
    let request = json!({"id": "1", "kind": "question", "questions": [], "deny_text": "sent"});
    tested.hear(
        json!({"type": "status", "watch": watch["id"], "status": {"state": "running",
        "queue": {"paused": true, "prompts": vec![prompt; more]},
        "requests": vec![request; more], "unread": false,
        "settings": {"model": {"provider": "claude"}, "permissions": "manual"}}}),
    );
    let status = &tested.status[&text::<ThreadId>("thread-1")];
    assert_eq!(status.queue.prompts.len(), limits::WAITING);
    assert_eq!(status.requests.len(), limits::WAITING);

    tested.client.list_models();
    let asked = tested.next_sent("list_models");
    let model = |efforts| {
        json!({"model": {"provider": "claude", "id": "opus"}, "name": "Opus",
            "efforts": vec!["high"; efforts], "older": false})
    };
    let group =
        |models: Vec<Value>| json!({"name": "Claude Code", "state": "ready", "models": models});
    let mut groups = vec![group(vec![]); more];
    groups[0] = group(vec![model(0); more]);
    groups[1] = group(vec![model(more)]);
    tested.hear(json!({"type": "reply", "id": asked["id"],
        "result": {"kind": "models", "groups": groups}}));
    let models = tested.others.iter().find_map(|told| match told {
        Told::Models(groups) => Some(groups),
        _ => None,
    });
    let groups = models.unwrap();
    assert_eq!(groups.len(), limits::CHOICES);
    assert_eq!(groups[0].models.len(), limits::CHOICES);
    assert_eq!(groups[1].models[0].efforts.len(), limits::CHOICES);
}

#[test]
fn copies_nobody_looks_at_go_first() {
    let mut tested = Tested::connected();
    let part = "a".repeat(15 << 20);
    let mut gone = Vec::new();
    for n in 0..6 {
        let name = format!("thread-{n}");
        let watch = open(&mut tested, &name);
        for seq in 2..6 {
            tested.hear(append(&watch, seq, &part));
            tested.copies.clear();
        }
        if n > 0 {
            tested.client.unwatch(&text(&name));
        }
        tested.settle();
        for told in tested.others.drain(..) {
            if let Told::Forget(thread) = told {
                gone.push(thread.as_str().to_owned());
            }
        }
    }
    assert_eq!(gone, ["thread-1", "thread-2"]);
}

#[test]
fn too_many_threads_end_the_connection() {
    let mut tested = Tested::connected();
    let watch = tested.next_sent("watch_threads");
    let threads: Vec<Value> = (0..=limits::THREADS)
        .map(|n| {
            json!({"id": format!("t{n}"), "space": "s", "title": "a", "state": "done",
                "pinned": false, "settled": false, "archived": false, "unread": false,
                "needs_attention": false, "active_ms": 1})
        })
        .collect();
    tested.hear(json!({"type": "list", "watch": watch["id"], "spaces": [], "threads": threads}));
    assert!(tested.threads.is_empty());
    assert!(matches!(tested.reach, Reach::Waiting(_)));
}
