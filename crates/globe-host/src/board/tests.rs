//! The real board loop with a stand-in at the Connect channel. No relay,
//! account, provider, phone, or installed profile participates.

#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

use super::{Boards, Log};
use crate::connect::cloud::{Done, News, Request};
use globe_connect::{
    assistant::{Said, What},
    relay::Message,
};
use globe_engine::{
    board::{Agent, Board, By, CloudAsk, CloudSeat, Fact, Maker, Say, TaskId, Team, Who},
    engine::{Engine, Space},
    models::Model,
};
use serde_json::json;
use std::{
    fs,
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const ASSISTANT: &str = "AAAAAAAAAAAAAAAAAAAAAA";
const DEVICE: &str = "test-device";

fn team() -> Team {
    Team {
        cloud: vec![CloudSeat {
            assistant: ASSISTANT.into(),
            maker: Maker::Chatgpt,
            name: "research".into(),
            title: "Research".into(),
        }],
        ..Team::default()
    }
}

fn project(root: &Path) -> Space {
    Space {
        root: root.join("project"),
        name: "Project".into(),
        symbol: "P".into(),
        colors: (0, 0),
        model: Model::default(),
        instructions: None,
    }
}

struct Owner {
    engine: Engine,
    boards: Arc<Boards>,
    space: String,
}

impl Owner {
    fn start(root: &Path) -> Self {
        let engine = Engine::new(None);
        let project = project(root);
        let space = project.id();
        engine.set_spaces(vec![project]);
        let boards = Boards::start(
            engine.test_owner(),
            root,
            Log(root.join("log")),
            Arc::default(),
            |_| {},
        )
        .unwrap();
        boards.cloud.connected(Some(DEVICE));
        assert_eq!(
            boards.say(Say::Team {
                space: space.clone(),
                team: team()
            }),
            None
        );
        let owner = Self {
            engine,
            boards,
            space,
        };
        owner.flush();
        owner
    }

    fn flush(&self) {
        assert_eq!(
            self.boards.say(Say::Cloud {
                space: self.space.clone(),
                ask: CloudAsk::List
            }),
            None
        );
        let end = Instant::now() + Duration::from_secs(10);
        while self.boards.busy() {
            assert!(
                Instant::now() < end,
                "The board did not finish processing the request."
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn next(&self) -> Message {
        self.flush();
        let Request {
            device,
            message,
            reply,
        } = self.boards.cloud.asked.try_recv().unwrap();
        assert_eq!(device, DEVICE);
        assert!(
            reply
                .send(Ok(Done {
                    code: None,
                    until: None
                }))
                .is_ok()
        );
        message
    }

    fn register(&self) {
        assert!(
            matches!(self.next(), Message::AssistantAdd { assistant, maker, .. }
            if assistant == ASSISTANT && maker == "chatgpt")
        );
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.boards.drain();
        self.boards.shutdown();
        self.engine.shutdown();
    }
}

/// Connect v1 stored these fields before the board gained a Clear action.
fn seed(root: &Path) -> TaskId {
    let space = project(root);
    fs::create_dir(&space.root).unwrap();
    let folder = root.join("board/v1");
    fs::create_dir_all(&folder).unwrap();
    let saved = json!({"seats":{ (ASSISTANT): {
        "maker": "chatgpt", "device":DEVICE, "heard":0, "removing":false
    }}, "last":0, "pending":null});
    fs::write(folder.join("assistants.json"), saved.to_string()).unwrap();
    globe_testing::make_private(folder.join("assistants.json"));
    fs::write(folder.join("username"), "sam").unwrap();
    globe_testing::make_private(folder.join("username"));
    fill(root)
}

fn fill(root: &Path) -> TaskId {
    let mut board = Board::open(&root.join("board/v1"), &project(root).id()).unwrap();
    board.set_team(team(), "sam", false).unwrap();
    if board.memory().unwrap().is_empty() {
        board.save_memory("Private memory.", Some("")).unwrap();
    }
    let main = Who::Agent(Agent::Main);
    board
        .call(main, "board_post", &json!({"text":"Private chat."}))
        .unwrap();
    board.call(main, "task_assign", &json!({
        "clientRequestId":"one", "seat":"research", "title":"Read", "text":"Check the article."
    })).unwrap();
    let task = *board.state().tasks.keys().next().unwrap();
    assert!(board.steps().unwrap().is_empty());
    board
        .call(
            main,
            "board_post",
            &json!({"task":task,"text":"Check the dates."}),
        )
        .unwrap();
    task
}

#[test]
fn a_host_restart_retries_the_same_cloud_sequence_and_acknowledges_each_mention_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let task = seed(root);
    let first = Owner::start(root);
    first.register();
    first.flush();
    let pending = first.boards.cloud.asked.try_recv().unwrap();
    let expected = format!("{}-{task}", first.space);
    let assigned = |message: &Message| {
        assert!(
            matches!(message, Message::AssistantSay { assistant, task, seq: 1, what:
            What::Assigned { project, title, text }, .. } if assistant == ASSISTANT && task == &expected
                && project == "project" && title == "Read" && text == "Check the article.")
        );
        assert!(!serde_json::to_string(message).unwrap().contains("Private"));
    };
    assigned(&pending.message);
    // The request was saved. The relay has not acknowledged it.
    drop(first);
    drop(pending);

    let owner = Owner::start(root);
    owner.register();
    assigned(&owner.next());
    assert!(
        matches!(owner.next(), Message::AssistantSay { seq: 2, what: What::Posted { text, .. }, .. }
        if text == "Check the dates.")
    );
    let reply = News::Said {
        assistant: ASSISTANT.into(),
        n: 1,
        task: expected,
        what: Some(Said::Posted {
            text: "@sam Which dates?".into(),
        }),
    };
    for _ in 0..2 {
        assert!(owner.boards.cloud.news.try_send(reply.clone()).is_ok());
        assert!(
            matches!(owner.next(), Message::AssistantHeard { assistant, n: 1, .. } if assistant == ASSISTANT)
        );
    }
    let (needed, alert) = owner.boards.alerts.next().unwrap();
    assert!(needed);
    assert_eq!(alert.space, owner.space);
    assert_eq!(alert.task, Some(task.0));
    assert_eq!(alert.text, "@sam Which dates?");
    owner.boards.alerts.done(&alert);
    owner.flush();
    assert!(owner.boards.alerts.next().is_none());
    assert!(
        owner
            .engine
            .test_owner()
            .project_threads(&project(root))
            .is_empty()
    );
    drop(owner);

    let board = Board::open(&root.join("board/v1"), &project(root).id()).unwrap();
    assert!(!board.needs_alert(alert.entry.unwrap()));
    assert_eq!(
        board
            .state()
            .posts
            .values()
            .filter(|post| post.by == By::Task(task))
            .count(),
        1
    );
    assert_eq!(board.memory().unwrap(), "Private memory.");
}

#[test]
fn unknown_connection_state_is_neither_used_nor_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _task = seed(root);
    let file = root.join("board/v1/assistants.json");
    let original = r#"{"seats":{},"last":1,"pending":null,"future":true}"#;
    fs::write(&file, original).unwrap();
    let owner = Owner::start(root);
    let _ = owner.boards.say(Say::Cloud {
        space: owner.space.clone(),
        ask: CloudAsk::Add {
            assistant: ASSISTANT.into(),
            maker: Maker::Chatgpt,
        },
    });
    owner.flush();
    assert!(owner.boards.cloud.asked.try_recv().is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
}

#[test]
fn clearing_a_cloud_board_retires_the_old_task_address_before_reusing_a_number() {
    use globe_engine::board::TaskState;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let task = seed(root);
    let owner = Owner::start(root);
    let space = owner.space.clone();
    owner.register();
    let old = match owner.next() {
        Message::AssistantSay { task, .. } => Some(task),
        _ => None,
    }
    .unwrap();
    assert!(matches!(owner.next(), Message::AssistantSay { seq: 2, .. }));
    assert_eq!(
        owner.boards.say(Say::Did {
            space: space.clone(),
            id: "cancel".into(),
            fact: Fact::Moved {
                task,
                to: TaskState::Dropped,
                text: String::new(),
                needs_user: false
            },
        }),
        None
    );
    assert!(matches!(owner.next(), Message::AssistantSay { seq: 3, .. }));
    owner.flush();
    let file = root.join("board/v1").join(&space).join("log.jsonl");
    let log = fs::read_to_string(&file).unwrap();
    let latest: globe_engine::board::Entry =
        serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(
        owner.boards.say(Say::Clear {
            space: space.clone(),
            last: latest.seq
        }),
        None
    );
    owner.flush();
    assert!(fs::read(&file).unwrap().is_empty());
    drop(owner);

    assert_eq!(fill(root), task);
    let next = Owner::start(root);
    next.register();
    let current = match next.next() {
        Message::AssistantSay { task, seq: 4, .. } => Some(task),
        _ => None,
    }
    .unwrap();
    assert_ne!(old, current);
    assert!(matches!(next.next(), Message::AssistantSay { seq: 5, .. }));
    for (n, route, text) in [(1, old, "Retired."), (2, current, "Current.")] {
        assert!(
            next.boards
                .cloud
                .news
                .try_send(News::Said {
                    assistant: ASSISTANT.into(),
                    n,
                    task: route,
                    what: Some(Said::Posted { text: text.into() }),
                })
                .is_ok()
        );
        assert!(matches!(next.next(), Message::AssistantHeard { n: heard, .. } if heard == n));
    }
    next.flush();
    drop(next);
    let log = fs::read_to_string(&file).unwrap();
    assert!(!log.contains("Retired."));
    assert!(log.contains("Current."));
}

#[test]
fn pause_holds_cloud_followups_until_a_new_owner_message() {
    let dir = tempfile::tempdir().unwrap();
    let task = seed(dir.path());
    let owner = Owner::start(dir.path());
    owner.register();
    owner.flush();
    let first = owner.boards.cloud.asked.try_recv().unwrap();
    assert!(matches!(
        first.message,
        Message::AssistantSay { seq: 1, .. }
    ));
    let space = owner.space.clone();
    assert_eq!(
        owner.boards.say(Say::Pause {
            space: space.clone()
        }),
        None
    );
    owner.flush();
    assert!(
        first
            .reply
            .send(Ok(Done {
                code: None,
                until: None
            }))
            .is_ok()
    );
    owner.flush();
    assert!(owner.boards.cloud.asked.try_recv().is_err());
    let (needed, notice) = owner.boards.alerts.next().unwrap();
    assert!(needed && notice.text.contains("paused"));

    assert_eq!(
        owner.boards.say(Say::Did {
            space,
            id: "resume".into(),
            fact: Fact::Posted {
                task: Some(task),
                text: "Continue.".into(),
                needs_user: false,
                reply: None
            },
        }),
        None
    );
    assert!(
        matches!(owner.next(), Message::AssistantSay { seq: 2, what: What::Posted { text, .. }, .. }
        if text == "Check the dates.")
    );
    assert!(
        matches!(owner.next(), Message::AssistantSay { seq: 3, what: What::Posted { text, .. }, .. }
        if text == "Continue.")
    );
    owner.flush();
    assert!(owner.boards.alerts.next().is_none());
}
