//! The message boards over the listener. The examples run line by line against
//! real boards, with a stand-in for the host's loop that owns them.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use common::{Computer, sign_in};
use globe_engine::board::{Agent, Board, Fact, Scene, TaskId};
use globe_protocol::limits::WATCHES;
use globe_remote::boards::{Ask, Boards, Watches};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, mpsc},
    thread,
};

/// What the example's computer does by itself.
type Act = fn(&mut Desk);

struct Desk {
    scene: Scene,
    name: String,
    there: bool,
}

impl Boards for Desk {
    fn spaces(&self) -> Vec<String> {
        self.there.then(|| "space-1".into()).into_iter().collect()
    }

    fn board(&mut self, space: &str) -> Option<&mut Board> {
        (self.there && space == "space-1").then_some(&mut self.scene.board)
    }

    fn waits(&self, _: &str) -> bool {
        false
    }

    fn username(&self) -> Option<String> {
        Some(self.name.clone())
    }

    fn call_user(&mut self, name: &str) -> Result<(), String> {
        self.scene.board.set_user(name)?;
        self.name = name.into();
        Ok(())
    }
}

enum Job {
    Ask(Box<Ask>),
    Act(Act),
}

/// A computer with the board of the examples, and the way to its loop.
fn computer(scene: Scene) -> (Computer, mpsc::Sender<Job>) {
    let mut computer = Computer::new("#!/bin/sh\n");
    let (jobs, queue) = mpsc::channel();
    let mut desk = Desk {
        scene,
        name: "sam".into(),
        there: true,
    };
    desk.scene.board.news();
    thread::spawn(move || {
        let mut watches = Watches::default();
        for job in queue {
            match job {
                Job::Ask(ask) => watches.answer(*ask, &mut desk),
                Job::Act(act) => act(&mut desk),
            }
            for (entry, receipts) in desk.scene.board.news() {
                watches.news("space-1", &desk.scene.board, &entry, receipts);
            }
            watches.look(&mut desk);
        }
    });
    let asks = jobs.clone();
    computer.boards = Some(Arc::new(move |ask| {
        let _ = asks.send(Job::Ask(ask.into()));
    }));
    computer.restart_listener();
    (computer, jobs)
}

/// Without the times, which are the host's own.
fn timeless(mut value: Value) -> Value {
    match &mut value {
        Value::Object(fields) => {
            fields.remove("at_ms");
            fields.values_mut().for_each(|v| *v = timeless(v.take()));
        }
        Value::Array(values) => values.iter_mut().for_each(|v| *v = timeless(v.take())),
        _ => {}
    }
    value
}

/// `acts` come before the line with that number.
fn play(name: &str, scene: Scene, acts: &[(usize, Act)]) {
    let (mut computer, jobs) = computer(scene);
    let (first, keys) = computer.pair();
    drop(first);
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/remote-protocol"
    );
    let text = fs::read_to_string(format!("{folder}/{name}.jsonl")).unwrap();
    let mut phone = None;
    for (number, line) in text.lines().enumerate() {
        for (_, act) in acts.iter().filter(|(at, _)| *at == number) {
            jobs.send(Job::Act(*act)).unwrap();
        }
        let line: Value = serde_json::from_str(line).unwrap();
        let message = &line["message"];
        if message["type"] == "hello" {
            computer.restart_listener();
            let fresh = phone.insert(computer.connect());
            assert_eq!(fresh.hello["features"], message["features"]);
            continue;
        }
        let phone = phone.as_mut().unwrap();
        if line["from"] == "app" {
            let mut message = message.clone();
            if message["op"] == "sign_in" {
                message["device"] = keys.device.clone().into();
                message["key"] = keys.key.clone().into();
            }
            phone.send_text(message.to_string());
        } else {
            let real = timeless(phone.next());
            assert_eq!(real, timeless(message.clone()), "{name}, line {number}");
        }
    }
}

#[test]
fn boards() {
    let report: Act = |desk| {
        let report = json!({"state": "ready", "text": "The toggle is in the settings and keeps what was picked."});
        desk.scene
            .does(Agent::Task(TaskId(4)), "task_report", report);
    };
    play(
        "boards",
        Scene::at_work(),
        &[(6, report), (10, |desk| desk.there = false)],
    );
}

#[test]
fn posts_in_pages() {
    let mut scene = Scene::at_work();
    for number in 1..=48 {
        scene.says(None, &format!("Note {number}."));
    }
    play("board-posts", scene, &[]);
}

#[test]
fn a_post_and_the_same_one_again() {
    play("board-post", Scene::at_work(), &[]);
    // Globe restarted in between.
    let restart: Act = |desk| desk.scene.restart();
    play("board-repeated-post", Scene::at_work(), &[(9, restart)]);
}

#[test]
fn a_choice_and_one_that_came_too_late() {
    play("board-choice", Scene::at_work(), &[]);
    let answer: Act = |desk| {
        let fact = Fact::Answered {
            question: 12,
            choice: 0,
        };
        desk.scene.board.user("window", fact).unwrap();
    };
    play("board-choice-late", Scene::at_work(), &[(9, answer)]);
}

#[test]
fn a_computer_without_boards_doesnt_offer_them() {
    let computer = Computer::new("#!/bin/sh\n");
    let (mut phone, _) = computer.pair();
    assert_eq!(phone.hello["features"], json!(["organize", "changes"]));
    let id = phone.send("watch_boards", Value::Null);
    assert_eq!(phone.reply(&id)["error"]["code"], "unknown_operation");
}

#[test]
fn a_watch_that_ended_says_nothing_more_and_makes_room() {
    let (computer, jobs) = computer(Scene::at_work());
    let (mut phone, _) = computer.pair();
    let watches: Vec<String> = (0..WATCHES)
        .map(|_| {
            let id = phone.send("watch_posts", json!({"space": "space-1"}));
            assert_eq!(phone.reply(&id)["result"]["kind"], "done");
            phone.find(|m| m["type"] == "posts" && m["watch"] == id);
            id
        })
        .collect();
    let id = phone.send("watch_boards", Value::Null);
    assert_eq!(phone.reply(&id)["error"]["code"], "busy");
    for watch in &watches[1..] {
        phone.result("unwatch", json!({"watch": watch}));
    }
    jobs.send(Job::Act(|desk| desk.scene.says(None, "Hello.")))
        .unwrap();
    let pushed = phone.next();
    assert_eq!(
        (&pushed["type"], &pushed["watch"]),
        (&json!("put_post"), &json!(watches[0]))
    );
    phone.result("ping", Value::Null);
    let id = phone.send("watch_boards", Value::Null);
    assert_eq!(phone.next()["id"], id);
    assert_eq!(phone.next()["type"], "boards");
}

/// The loop that owns the boards goes on, and so do the other phones.
#[test]
fn a_phone_that_reads_nothing_is_dropped_and_comes_back() {
    let (computer, jobs) = computer(Scene::at_work());
    let (mut slow, keys) = computer.pair();
    let id = slow.send("watch_posts", json!({"space": "space-1"}));
    slow.reply(&id);
    let (mut other, _) = computer.pair();
    let id = other.send("watch_posts", json!({"space": "space-1"}));
    other.reply(&id);
    let flood: Act = |desk| desk.scene.says(None, &"a".repeat(16 * 1024));
    for _ in 0..1200 {
        jobs.send(Job::Act(flood)).unwrap();
        other.find(|m| m["type"] == "put_post");
    }
    let mut read = 0;
    while slow.read().is_some() {
        read += 1;
    }
    assert!(read < 1200, "{read}");
    let mut back = computer.connect();
    back.result("sign_in", sign_in(&keys));
    let id = back.send("watch_posts", json!({"space": "space-1"}));
    back.reply(&id);
    assert_eq!(back.next()["type"], "posts");
}

#[test]
fn a_removed_phone_writes_nothing() {
    let (computer, jobs) = computer(Scene::at_work());
    let (mut phone, keys) = computer.pair();
    phone.result("ping", Value::Null);
    // The loop is busy while the phone asks and is removed.
    let (go, wait) = mpsc::channel::<()>();
    static WAIT: std::sync::Mutex<Option<mpsc::Receiver<()>>> = std::sync::Mutex::new(None);
    *WAIT.lock().unwrap() = Some(wait);
    let hold: Act = |_| {
        let wait = WAIT.lock().unwrap().take().unwrap();
        let _ = wait.recv();
    };
    jobs.send(Job::Act(hold)).unwrap();
    phone.send("post", json!({"space": "space-1", "text": "Too late."}));
    phone.result("ping", Value::Null);
    computer.listener().remove_device(&keys.device).unwrap();
    go.send(()).unwrap();
    let (mut other, _) = computer.pair();
    let id = other.send("watch_posts", json!({"space": "space-1"}));
    other.reply(&id);
    let posts = other.next()["posts"].to_string();
    assert!(!posts.contains("Too late."), "{posts}");
}

#[test]
fn a_reply_can_be_reacted_to_pinned_and_removed() {
    play("board-post-actions", Scene::at_work(), &[]);
}
