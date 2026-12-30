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
    Hold(mpsc::Receiver<()>),
    Clear,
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
                Job::Hold(wait) => {
                    let _ = wait.recv();
                }
                Job::Clear => {
                    let board = &mut desk.scene.board;
                    board.clear(board.state().last).unwrap();
                    watches.cleared("space-1");
                }
            }
            for (entry, receipts) in desk.scene.board.news_with_receipts() {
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
fn clearing_replaces_a_watched_page_before_post_numbers_are_reused() {
    let mut scene = Scene::default();
    scene.says(None, "Before");
    scene.says(None, "Also before");
    let (computer, jobs) = computer(scene);
    let (mut phone, _) = computer.pair();
    let watch = phone.send("watch_posts", json!({"space": "space-1"}));
    phone.reply(&watch);
    let old = phone.next();
    assert_eq!(old["posts"][1]["text"], "Also before");
    jobs.send(Job::Clear).unwrap();
    jobs.send(Job::Act(|desk| desk.scene.says(None, "After")))
        .unwrap();
    assert_eq!(
        phone.next(),
        json!({"type": "posts", "watch": watch, "posts": [], "earlier": false})
    );
    let next = phone.next();
    assert_eq!(next["type"], "put_post");
    assert_eq!(next["watch"], watch);
    assert_eq!(next["post"]["id"], old["posts"][0]["id"]);
    assert_eq!(next["post"]["text"], "After");
}

#[test]
fn an_overloaded_board_ends_only_the_connection_it_could_not_serve() {
    let mut computer = Computer::new("#!/bin/sh\n");
    computer.boards = Some(Arc::new(Ask::busy));
    computer.restart_listener();
    let (mut blocked, keys) = computer.pair();
    let mut other = computer.sign_in(&keys);
    blocked.send("watch_boards", Value::Null);
    assert!(blocked.read().is_none());
    assert_eq!(other.result("ping", Value::Null)["kind"], "done");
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
    jobs.send(Job::Hold(wait)).unwrap();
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
fn a_revoked_channel_cannot_finish_a_queued_board_write() {
    use futures_lite::{FutureExt, future::zip};
    use globe_connect::testing::{Kept, Streams, household, known};
    use std::time::Duration;

    let (computer, jobs) = computer(Scene::default());
    let host = Kept::new(known("computer"), household());
    let device = Kept::new(known("phone"), household());
    let streams = Streams::default();
    let relay = Arc::new(streams.relay());
    let channels = globe_remote::Channels::new(
        computer.engine.clone(),
        &computer.folder(),
        "Test computer".into(),
        computer.connections.clone(),
        computer.boards.clone(),
        relay.clone(),
        host.members.clone(),
    )
    .unwrap();
    let accept = async { channels.answer(streams.opened.recv().await.unwrap()) };
    let open = globe_connect::open(&relay, &device.members, host.members.id());
    let (_, sealed) = async_io::block_on(zip(accept, open).or(async {
        async_io::Timer::after(Duration::from_secs(30)).await;
        panic!("the test relay did not open a channel")
    }));
    let mut remote = common::Phone::sealed(sealed.unwrap());
    let post = |text: &str| json!({"space": "space-1", "text": text});
    remote.result("post", post("Accepted."));
    let (go, wait) = mpsc::channel();
    jobs.send(Job::Hold(wait)).unwrap();
    remote.send("post", post("Too late."));
    remote.result("ping", Value::Null);
    host.members.remove(device.members.id());
    go.send(()).unwrap();

    // The other transport sees exactly the post the device was allowed to send.
    let (mut paired, _) = computer.pair();
    let watch = paired.send("watch_posts", json!({"space": "space-1"}));
    paired.reply(&watch);
    let page = paired.next();
    assert_eq!(page["posts"].as_array().unwrap().len(), 1);
    assert_eq!(page["posts"][0]["text"], "Accepted.");
}

#[test]
fn a_reply_can_be_reacted_to_pinned_and_removed() {
    play("board-post-actions", Scene::at_work(), &[]);
}
