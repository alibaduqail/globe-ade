//! Other computers in the real window. Each is an engine and a listener in this
//! process, behind a road that a test can close.

#[path = "../../../../globe-remote/tests/common/mod.rs"]
pub(in crate::shell) mod computer;
#[allow(dead_code, clippy::disallowed_methods)]
#[path = "../../../../globe-engine/tests/far/road.rs"]
mod road;

use crate::{
    chat::Chat,
    shell::{
        Page, Quit, Shell,
        connect::tests::{device, joined},
        host::tests::{Served, until},
    },
    spaces::Settings,
};
use async_channel::Receiver;
use computer::{ALLOW, Computer, INTERRUPT, TEXT, replay};
use globe_connect::list::Kind;
use globe_engine::{
    engine::{Auth, ThreadHandle},
    history::Record,
    models::Model,
};
use globe_host::connect::{Device, Status};
use gpui::{
    App, ClipboardItem, Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, point, px, size,
};
use road::Road;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap, ops::Range, rc::Rc, time::Duration};

mod organize;
mod review;

/// Another computer of the user, and the way there.
struct There {
    computer: Computer,
    road: Road,
    auth: Auth,
}

impl There {
    fn new(script: &str) -> Self {
        let computer = Computer::new(script);
        let (phone, keys) = computer.pair();
        let host = phone.hello["host"]["id"].as_str().unwrap();
        let auth = road::key(host, &keys.device, &keys.key);
        let road = Road::to(computer.listener().port());
        Self {
            computer,
            road,
            auth,
        }
    }

    /// The only thread it has, once there is one.
    fn thread(&self, cx: &mut VisualTestContext) -> ThreadHandle {
        let threads = || self.computer.engine.watch_threads().threads;
        until(cx, |_| threads().len() == 1);
        self.computer.engine.thread(&threads()[0].id).unwrap()
    }
}

struct Desk {
    served: Served,
    there: Rc<HashMap<&'static str, There>>,
    here: tempfile::TempDir,
}

impl Desk {
    fn new(there: impl IntoIterator<Item = (&'static str, There)>) -> Self {
        Self {
            served: Served::new(),
            there: Rc::new(there.into_iter().collect()),
            here: tempfile::tempdir().unwrap(),
        }
    }

    /// Opens the window, with Globe Connect not heard from yet.
    fn open<'a>(&self, cx: &'a mut TestAppContext) -> (Entity<Shell>, &'a mut VisualTestContext) {
        let (shell, cx) = self.served.open(cx);
        cx.update(|_, cx| cx.set_reduce_motion(true));
        cx.simulate_resize(size(px(1100.), px(900.)));
        let (there, here) = (self.there.clone(), self.here.path().to_owned());
        shell.update(cx, |shell, _| {
            shell.host.road = Some(Box::new(move |device| {
                let (road, auth) = (there[device].road.clone(), there[device].auth.clone());
                let dial = Box::new(move || road.dial());
                (auth, dial, here.join(device))
            }));
        });
        (shell, cx)
    }

    fn say(&self, shell: &Entity<Shell>, cx: &mut VisualTestContext, status: &Status) {
        let message = serde_json::to_value(globe_host::Said::Connect(status.clone())).unwrap();
        self.served.engine.tell_window_of_host(message);
        until(cx, |cx| {
            cx.read(|cx| shell.read(cx).connect.read(cx).status() == status)
        });
    }

    fn join(&self, shell: &Entity<Shell>, cx: &mut VisualTestContext, ids: &[&str]) {
        let devices = ids.iter().map(|id| device(id, None)).collect();
        self.say(shell, cx, &joined(devices));
    }

    /// Adds a computer that says what the test wants.
    fn puppet(&self, shell: &Entity<Shell>, cx: &mut VisualTestContext) -> road::End {
        let dials = self.puppets(shell, cx);
        road::within(dials.recv()).unwrap().unwrap()
    }

    /// The same, for a test that needs more than one connection.
    fn puppets(&self, shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Receiver<road::End> {
        let (dial, dials) = road::puppet();
        let (dial, folder) = (RefCell::new(Some(dial)), self.here.path().join("laptop"));
        shell.update(cx, |shell, _| {
            shell.host.road = Some(Box::new(move |_| {
                let dial = Box::new(dial.take().unwrap());
                (Auth::Channel, dial, folder.clone())
            }));
        });
        self.join(shell, cx, &["laptop"]);
        dials
    }

    /// A window with one other computer, whose space is on screen.
    fn at<'a>(&self, cx: &'a mut TestAppContext) -> (Entity<Shell>, &'a mut VisualTestContext) {
        let (shell, cx) = self.open(cx);
        self.join(&shell, cx, &["laptop"]);
        until(cx, |cx| spaces(&shell, cx).len() == 2);
        go(&shell, cx, 1);
        (shell, cx)
    }
}

/// The name of each space and of the computer it is on.
fn spaces(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<(String, Option<String>)> {
    cx.read(|cx| {
        let spaces = shell.read(cx).spaces.iter();
        spaces
            .map(|space| {
                let computer = space.computer_name(cx).map(|name| name.to_string());
                (space.project.name(), computer)
            })
            .collect()
    })
}

fn go(shell: &Entity<Shell>, cx: &mut VisualTestContext, index: usize) {
    cx.update(|window, cx| shell.update(cx, |shell, cx| shell.switch(index, window, cx)));
    cx.run_until_parked();
}

fn chat(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Chat> {
    cx.read(|cx| {
        let shell = shell.read(cx);
        let space = &shell.spaces[shell.active];
        space.threads[space.selected].clone()
    })
}

fn draft(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    let chat = chat(shell, cx);
    cx.read(|cx| chat.read(cx).draft_text(cx)).unwrap()
}

fn transcript(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    let chat = chat(shell, cx);
    cx.read(|cx| chat.read(cx).transcript(cx))
}

fn read<T>(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    look: impl FnOnce(&Chat, &App) -> T,
) -> T {
    let chat = chat(shell, cx);
    cx.read(|cx| look(chat.read(cx), cx))
}

fn busy(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    read(shell, cx, |chat, _| chat.summary().busy)
}

/// Why the computer on screen can't be used now.
fn line(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    cx.read(|cx| {
        let shell = shell.read(cx);
        let computer = shell.spaces[shell.active].computer.as_ref()?;
        Some(computer.read(cx).line()?.text)
    })
}

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector);
    let at = at.unwrap_or_else(|| panic!("missing {selector}")).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn shows(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn send(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    let button = if shows(cx, "send") { "send" } else { "queue" };
    click(cx, button);
}

fn here(name: &str) -> (String, Option<String>) {
    (name.into(), None)
}

fn on(name: &str, computer: &str) -> (String, Option<String>) {
    (name.into(), Some(computer.into()))
}

#[gpui::test]
fn without_other_computers_nothing_is_different(cx: &mut TestAppContext) {
    let desk = Desk::new([]);
    let (shell, cx) = desk.open(cx);
    desk.join(&shell, cx, &[]);
    // A phone is no place for a space.
    let phone = Device {
        kind: globe_connect::list::Kind::Phone,
        ..device("phone", None)
    };
    desk.say(&shell, cx, &joined(vec![phone]));
    assert_eq!(spaces(&shell, cx), [here("project")]);
    assert!(shows(cx, "graph-toggle"));
    assert!(!shows(cx, "space-computer"));
    click(cx, "space-menu");
    assert!(shows(cx, "finder"));
    assert!(!shows(cx, "finder-computer"));
}

#[gpui::test]
fn a_computer_comes_in_below_and_leaves_the_screen_alone(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(TEXT, &[])))]);
    let (shell, cx) = desk.open(cx);
    let before = chat(&shell, cx);
    cx.simulate_input("half a tho");
    desk.join(&shell, cx, &["laptop"]);
    until(cx, |cx| spaces(&shell, cx).len() == 2);
    cx.simulate_input("ught");
    assert_eq!(
        spaces(&shell, cx),
        [here("project"), on("paper-planes", "laptop")]
    );
    assert_eq!(chat(&shell, cx), before);
    assert_eq!(draft(&shell, cx), "half a thought");
    // The other devices hear of this computer's projects only.
    let engine = cx.read(|cx| shell.read(cx).engine.clone());
    cx.update(|_, cx| shell.update(cx, |shell, _| shell.save()));
    assert_eq!(engine.spaces().len(), 1);

    click(cx, "space-menu");
    assert!(shows(cx, "finder-computer"));
    click(cx, "finder-1");
    assert!(shows(cx, "space-computer"));
    // What needs its files isn't offered.
    assert!(!shows(cx, "graph-toggle"));
    assert!(!shows(cx, "terminal"));
}

#[gpui::test]
fn a_prompt_runs_there_and_the_reply_is_read_here(cx: &mut TestAppContext) {
    let there = There::new(&replay(TEXT, &[(" second (", "go")]));
    let desk = Desk::new([("laptop", there)]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "What is a git worktree?");
    until(cx, |cx| transcript(&shell, cx).contains("lets you"));
    assert_eq!(draft(&shell, cx), "");
    assert_eq!(cx.read(|cx| shell.read(cx).engine.working()), 0);
    let there = &desk.there["laptop"];
    let thread = there.thread(cx);
    assert!(thread.busy());

    there.computer.release("go");
    until(cx, |cx| !busy(&shell, cx));
    // The list says so too.
    assert_eq!(
        read(&shell, cx, |chat, _| chat.summary().title.to_string()),
        thread.read(|thread| thread.summary().title.to_string())
    );
}

/// What the system showed after a reply on another device of this kind, while
/// another app was in front.
fn told_by(kind: Kind, cx: &mut TestAppContext) -> usize {
    let desk = Desk::new([("laptop", There::new(&replay(TEXT, &[(" second (", "go")])))]);
    let (shell, cx) = desk.at(cx);
    let one = Device {
        kind,
        ..device("laptop", None)
    };
    desk.say(&shell, cx, &joined(vec![one]));
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "What is a git worktree?");
    until(cx, |cx| busy(&shell, cx));
    cx.deactivate_window();
    desk.there["laptop"].computer.release("go");
    until(cx, |cx| !busy(&shell, cx));
    cx.run_until_parked();
    cx.shown_system_notifications().len()
}

#[gpui::test]
fn this_window_tells_for_a_server_which_has_no_screen(cx: &mut TestAppContext) {
    assert_eq!(told_by(Kind::Server, cx), 1);
}

#[gpui::test]
fn another_computer_tells_for_itself(cx: &mut TestAppContext) {
    assert_eq!(told_by(Kind::Computer, cx), 0);
}

/// The board of a computer is on that computer, and the protocol brings none.
#[gpui::test]
fn main_chat_has_the_spaces_of_this_computer_only(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(ALLOW, &[])))]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "Make a file");
    until(cx, |cx| shows(cx, "request"));
    let at = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| (shell.active, shell.talk.is_some()))
    };
    assert!(!shows(cx, "main-agent") && !shows(cx, "threads"));
    cx.simulate_keystrokes("secondary-shift-t");
    assert!(!shows(cx, "threads-panel"));

    // It opens over a space of this computer, and lists no other.
    click(cx, "talk");
    assert_eq!(at(cx), (0, true));
    assert!(shows(cx, "space-box-0") && !shows(cx, "space-box-1"));

    // What waits for the user there is listed all the same, and opens there.
    click(cx, "needs");
    click(cx, "need-thread");
    assert_eq!(at(cx), (1, false));
    assert!(shows(cx, "request"));
    // The other space is still in the switcher, and closes Main Chat.
    click(cx, "talk");
    click(cx, "space-1");
    assert_eq!(at(cx), (1, false));
    click(cx, "space-0");
    assert!(shows(cx, "main-agent") && shows(cx, "threads"));
}

#[gpui::test]
fn an_answer_and_a_stop_reach_the_agent(cx: &mut TestAppContext) {
    let desk = Desk::new([
        ("laptop", There::new(&replay(ALLOW, &[]))),
        ("studio", There::new(&replay(INTERRUPT, &[]))),
    ]);
    let (shell, cx) = desk.open(cx);
    desk.join(&shell, cx, &["laptop", "studio"]);
    until(cx, |cx| spaces(&shell, cx).len() == 3);
    for (index, button) in [(1, "allow"), (2, "stop")] {
        go(&shell, cx, index);
        until(cx, |cx| line(&shell, cx).is_none());
        send(cx, "Make a file");
        until(cx, |cx| shows(cx, "request"));
        // It asks from every other space too.
        go(&shell, cx, 0);
        assert!(shows(
            cx,
            if index == 1 {
                "space-status-1"
            } else {
                "space-status-2"
            }
        ));
        go(&shell, cx, index);
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        click(cx, button);
        until(cx, |cx| !busy(&shell, cx));
        assert!(!shows(cx, "request"));
    }
    let received = desk.there["laptop"].computer.received();
    assert!(received.contains(r#""behavior":"allow""#), "{received}");
    let received = desk.there["studio"].computer.received();
    assert!(received.contains("interrupt"), "{received}");
}

#[gpui::test]
fn a_computer_that_goes_off_during_a_reply_comes_back(cx: &mut TestAppContext) {
    let there = There::new(&replay(TEXT, &[(" second (", "go")]));
    let desk = Desk::new([("laptop", there)]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "What is a git worktree?");
    until(cx, |cx| transcript(&shell, cx).contains("lets you"));

    let there = &desk.there["laptop"];
    there.road.close();
    until(cx, |cx| line(&shell, cx).is_some());
    let text = line(&shell, cx).unwrap();
    assert_eq!(text, "Can’t reach laptop. Trying again.");
    assert!(shows(cx, "computer-line"));
    // What was read stays, and so do the words that can't go.
    assert!(transcript(&shell, cx).contains("lets you"));
    send(cx, "And then?");
    assert_eq!(draft(&shell, cx), "And then?");
    assert_eq!(spaces(&shell, cx).len(), 2);

    // The reply went on over there.
    there.computer.release("go");
    computer::finish(&there.thread(cx));
    there.road.open();
    click(cx, "computer-retry");
    until(cx, |cx| line(&shell, cx).is_none() && !busy(&shell, cx));
    assert!(!shows(cx, "computer-line"));
    // The list says that it is over before the rest of the reply is here.
    until(cx, |cx| {
        transcript(&shell, cx).contains("check out a second")
    });
    let whole = transcript(&shell, cx);
    assert_eq!(whole.matches("lets you").count(), 1);
    assert_eq!(draft(&shell, cx), "And then?");
}

#[gpui::test]
fn a_computer_that_starts_is_tried_at_once(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(TEXT, &[])))]);
    let (shell, cx) = desk.open(cx);
    desk.there["laptop"].road.close();
    let mut off = joined(vec![device("laptop", None)]);
    off.devices[1].online = false;
    desk.say(&shell, cx, &off);
    let line = |cx: &VisualTestContext| {
        cx.read(|cx| {
            let computer = shell.read(cx).others.computers[0].read(cx);
            computer.line().map(|line| line.text)
        })
    };
    let waits = "Globe isn’t running on laptop. Trying again.";
    until(cx, |cx| line(cx).as_deref() == Some(waits));
    // It has no spaces yet, so the list of them says why.
    click(cx, "space-menu");
    assert!(shows(cx, "finder-retry"));
    // Nothing is tried while the user has it switched off.
    off.state = globe_host::connect::State::Off;
    desk.say(&shell, cx, &off);
    until(cx, |cx| {
        line(cx).is_some_and(|line| line.starts_with("Globe Connect is off."))
    });
    assert!(!shows(cx, "finder-retry"));
    desk.there["laptop"].road.open();
    desk.join(&shell, cx, &["laptop"]);
    until(cx, |cx| line(cx).is_none() && spaces(&shell, cx).len() == 2);
}

#[gpui::test]
fn a_refused_prompt_stays_and_says_why(cx: &mut TestAppContext) {
    let desk = Desk::new([]);
    let (shell, cx) = desk.open(cx);
    let end = desk.puppet(&shell, cx);
    end.greet(&["a"]);
    until(cx, |cx| spaces(&shell, cx).len() == 2);
    go(&shell, cx, 1);
    end.show("done");
    until(cx, |cx| shows(cx, "send"));
    send(cx, "One more");
    let asked = end.asked("send_prompt");
    // It is on its way, and nobody knows yet.
    assert!(busy(&shell, cx));
    end.say(&json!({"type": "reply", "id": asked["id"],
        "error": {"code": "busy", "message": "The thread is moving. Try again."}}));
    until(cx, |cx| {
        !busy(&shell, cx) && draft(&shell, cx) == "One more"
    });
    let why = read(&shell, cx, |chat, _| chat.problem());
    assert_eq!(why.as_deref(), Some("The thread is moving. Try again."));
}

/// The agent there couldn't read a file that is on this computer.
#[gpui::test]
fn a_long_paste_stays_text(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(TEXT, &[])))]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    let log = "a line\n".repeat(1_500);
    cx.write_to_clipboard(ClipboardItem::new_string(log.clone()));
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    assert_eq!(draft(&shell, cx), log);
}

#[gpui::test]
fn a_new_thread_starts_there(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(TEXT, &[])))]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "What is a git worktree?");
    until(cx, |cx| {
        !busy(&shell, cx) && transcript(&shell, cx).contains("second")
    });
    let first = chat(&shell, cx);
    click(cx, "new-thread");
    assert_ne!(chat(&shell, cx), first);
    send(cx, "And a stash?");
    let there = &desk.there["laptop"];
    until(cx, |_| {
        there.computer.engine.watch_threads().threads.len() == 2
    });
    until(cx, |cx| {
        !busy(&shell, cx) && transcript(&shell, cx).contains("second")
    });
    let count = cx.read(|cx| shell.read(cx).spaces[1].threads.len());
    assert_eq!(count, 2);
}

#[gpui::test]
fn what_is_read_stays_in_place_when_earlier_messages_come(cx: &mut TestAppContext) {
    let desk = Desk::new([]);
    let (shell, cx) = desk.open(cx);
    let end = desk.puppet(&shell, cx);
    end.greet(&["a"]);
    until(cx, |cx| spaces(&shell, cx).len() == 2);
    go(&shell, cx, 1);
    let turns = |numbers: Range<usize>| -> Vec<Value> {
        let turn = |i: usize| {
            let text = format!("Answer {i}. ").repeat(60);
            let item = json!({"id": "1", "kind": "text", "text": text, "state": "done"});
            json!({"id": i.to_string(), "prompt": format!("Question {i}"),
                "state": "completed", "items": [item]})
        };
        numbers.map(turn).collect()
    };
    let watch = end.asked("watch_thread");
    end.reply(&watch, json!({"kind": "done"}));
    end.say(&json!({"type": "snapshot", "watch": watch["id"],
        "cursor": {"run": "run-1", "seq": 1}, "turns": turns(11..31), "earlier": true}));
    end.status(&watch, "done");
    until(cx, |cx| transcript(&shell, cx).contains("Question 30"));

    let list = cx.debug_bounds("live-transcript").unwrap().center();
    let now = |cx: &VisualTestContext| read(&shell, cx, |chat, cx| chat.reading_now(cx));
    for _ in 0..200 {
        cx.simulate_event(ScrollEvent {
            position: list,
            delta: ScrollDelta::Pixels(point(px(0.), px(130.))),
            ..Default::default()
        });
        cx.run_until_parked();
        if now(cx).0.contains("Answer 11.") {
            break;
        }
    }
    let seen = now(cx);
    assert!(seen.0.contains("Answer 11."), "{seen:?}");
    let asked = end.asked("load_earlier");
    assert_eq!(asked["before"], "11");
    end.reply(
        &asked,
        json!({"kind": "earlier_turns", "turns": turns(1..11), "earlier": false}),
    );
    until(cx, |cx| transcript(&shell, cx).contains("Question 1\n"));
    assert_eq!(now(cx), seen);
    // Not once more, and the end is still the end.
    assert!(!shows(cx, "earlier"));
    assert!(transcript(&shell, cx).trim_end().ends_with("Answer 30."));
}

#[gpui::test]
fn a_removed_computer_leaves_unsent_text_to_copy(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(TEXT, &[])))]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "What is a git worktree?");
    until(cx, |cx| {
        !busy(&shell, cx) && transcript(&shell, cx).contains("second")
    });
    cx.simulate_input("not sent");
    desk.join(&shell, cx, &[]);
    cx.run_until_parked();
    assert_eq!(spaces(&shell, cx).len(), 2);
    assert!(shows(cx, "computer-line"));
    assert!(!shows(cx, "computer-retry"));
    assert_eq!(
        line(&shell, cx).unwrap(),
        "laptop is no longer one of your devices."
    );
    assert!(transcript(&shell, cx).contains("second"));
    click(cx, "send");
    assert_eq!(draft(&shell, cx), "not sent");
    // It waits for the user, also from another space.
    go(&shell, cx, 0);
    assert_eq!(spaces(&shell, cx).len(), 2);
    go(&shell, cx, 1);
    cx.simulate_keystrokes("secondary-a backspace");
    assert_eq!(draft(&shell, cx), "");
    go(&shell, cx, 0);
    assert_eq!(spaces(&shell, cx), [here("project")]);
    assert!(cx.read(|cx| shell.read(cx).others.computers.is_empty()));
}

#[gpui::test]
fn a_thread_removed_there_goes_once_nobody_reads_it(cx: &mut TestAppContext) {
    let there = There::new(&replay(TEXT, &[]));
    for title in ["Older", "Newer"] {
        let mut record = Record::new(there.computer.project());
        record.title = title.into();
        record.session.import_exchange("Hi".into(), title.into());
        there.computer.engine.adopt(record, Model::default());
    }
    let desk = Desk::new([("laptop", there)]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| read(&shell, cx, |chat, _| chat.is_current()));
    let shown = chat(&shell, cx);
    let title = read(&shell, cx, |chat, _| chat.summary().title.to_string());
    // It is followed only while it is on screen.
    go(&shell, cx, 0);
    until(cx, |cx| !cx.read(|cx| shown.read(cx).is_current()));
    go(&shell, cx, 1);
    until(cx, |cx| read(&shell, cx, |chat, _| chat.is_current()));

    let engine = &desk.there["laptop"].computer.engine;
    let threads = engine.watch_threads().threads;
    let gone = threads
        .iter()
        .find(|one| one.summary.title == title)
        .unwrap();
    engine.thread(&gone.id).unwrap().close();
    // The computer ends the connection with the thread, and takes the next one.
    until(cx, |cx| {
        line(&shell, cx).is_none() && shows(cx, "computer-line")
    });
    assert!(transcript(&shell, cx).contains(&title));
    click(cx, "new-thread");
    let left = cx.read(|cx| {
        let threads = shell.read(cx).spaces[1].threads.iter();
        let titles = threads.map(|chat| chat.read(cx).summary().title.to_string());
        titles.collect::<Vec<_>>()
    });
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(!left.contains(&title), "{left:?}");
}

#[gpui::test]
fn two_computers_with_one_name_are_told_apart(cx: &mut TestAppContext) {
    let desk = Desk::new([
        ("one", There::new(&replay(TEXT, &[]))),
        ("two", There::new(&replay(TEXT, &[]))),
    ]);
    let (shell, cx) = desk.open(cx);
    let named = |id: &str| Device {
        name: "Studio".into(),
        ..device(id, None)
    };
    desk.say(&shell, cx, &joined(vec![named("one"), named("two")]));
    until(cx, |cx| spaces(&shell, cx).len() == 3);
    assert_eq!(
        spaces(&shell, cx),
        [
            here("project"),
            on("paper-planes", "Studio"),
            on("paper-planes", "Studio (2)")
        ]
    );
    // Each keeps to its own agents.
    go(&shell, cx, 2);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "Go");
    desk.there["two"].thread(cx);
    let first = &desk.there["one"].computer.engine;
    assert!(first.watch_threads().threads.is_empty());
}

#[gpui::test]
fn quitting_counts_only_the_agents_of_this_computer(cx: &mut TestAppContext) {
    let there = There::new(&replay(TEXT, &[(" second (", "go")]));
    let desk = Desk::new([("laptop", there)]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "What is a git worktree?");
    until(cx, |cx| transcript(&shell, cx).contains("lets you"));
    // Globe Connect itself is a reason to ask, so it is off here.
    let off = Status {
        state: globe_host::connect::State::Off,
        ..joined(vec![device("laptop", None)])
    };
    desk.say(&shell, cx, &off);
    cx.simulate_input("for later");
    cx.dispatch_action(Quit);
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    cx.update(|_, cx| shell.update(cx, |shell, cx| shell.shutdown(cx)));
    let there = &desk.there["laptop"];
    let thread = there.thread(cx);
    assert!(thread.busy(), "the agent there was stopped");
    there.computer.release("go");
    computer::finish(&thread);
    let text = std::fs::read_dir(desk.here.path().join("laptop")).unwrap();
    let text: String = text
        .filter_map(|file| std::fs::read_to_string(file.ok()?.path()).ok())
        .collect();
    assert!(text.contains("for later"), "{text}");
}

#[gpui::test]
fn what_was_open_there_is_open_again_and_outlives_a_computer_that_is_off(cx: &mut TestAppContext) {
    let there = There::new(&replay(TEXT, &[]));
    for title in ["Older", "Newer"] {
        let mut record = Record::new(there.computer.project());
        record.title = title.into();
        record.session.import_exchange("Hi".into(), title.into());
        there.computer.engine.adopt(record, Model::default());
    }
    let desk = Desk::new([("laptop", there)]);
    let file = desk.here.path().join("spaces.json");
    let (shell, cx) = desk.at(cx);
    shell.update(cx, |shell, _| shell.preferences = Some(file.clone()));
    let other = cx.read(|cx| {
        let space = &shell.read(cx).spaces[1];
        assert_eq!(space.threads.len(), 2);
        space.threads[1 - space.selected].clone()
    });
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.select_thread(other.entity_id(), window, cx);
        });
    });
    let id = cx.read(|cx| other.read(cx).id().to_owned());
    shell.read_with(cx, |shell, _| shell.saver.finish());
    let saved = Settings::load(&file).unwrap();
    // The window opens with a space of this computer.
    assert_eq!((saved.projects.len(), saved.active), (1, 0));
    assert_eq!(saved.elsewhere.len(), 1);
    assert_eq!(saved.elsewhere[0].last_thread.as_ref(), Some(&id));

    // Another launch, first while the computer is off.
    let settings = saved.elsewhere;
    desk.join(&shell, cx, &[]);
    go(&shell, cx, 0);
    assert_eq!(spaces(&shell, cx).len(), 1);
    shell.update(cx, |shell, _| shell.others.kept = settings.clone());
    desk.there["laptop"].road.close();
    desk.join(&shell, cx, &["laptop"]);
    cx.update(|_, cx| shell.update(cx, |shell, _| shell.save()));
    shell.read_with(cx, |shell, _| shell.saver.finish());
    assert_eq!(Settings::load(&file).unwrap().elsewhere, settings);
    desk.there["laptop"].road.open();
    cx.update(|_, cx| {
        shell.update(cx, |shell, cx| {
            shell.others.computers[0].update(cx, |computer, cx| computer.try_again(cx));
        });
    });
    until(cx, |cx| spaces(&shell, cx).len() == 2);
    go(&shell, cx, 1);
    assert_eq!(read(&shell, cx, |chat, _| chat.id().to_owned()), id);
}

#[gpui::test]
fn settings_change_only_the_spaces_of_this_computer(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(TEXT, &[])))]);
    let (shell, cx) = desk.at(cx);
    click(cx, "settings");
    assert!(shows(cx, "elsewhere-colors"));
    assert!(!shows(cx, "reset-theme"));
    click(cx, "spaces");
    assert!(shows(cx, "activate-0"));
    assert!(shows(cx, "elsewhere-note"));
    assert!(!shows(cx, "edit-profile") && !shows(cx, "space-down-0"));
    click(cx, "done");
    cx.simulate_keystrokes("secondary-1");
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| shell.read(cx).active), 0);
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            let space = shell.spaces[shell.active].id();
            shell.remove(space, window, cx);
        })
    });
    assert_eq!(spaces(&shell, cx).len(), 2, "the last one here stays");
    assert!(cx.read(|cx| shell.read(cx).spaces[1].page == Page::Chat));
}

/// Streams a reply after `before` and hands over what draws each chunk of it.
/// `shell/perf.rs` measures it.
pub(in crate::shell) fn stream<'a>(
    cx: &mut TestAppContext,
    before: &str,
    chunks: impl Iterator<Item = &'a String>,
    mut measure: impl FnMut(&mut dyn FnMut()),
) {
    let desk = Desk::new([]);
    let (shell, cx) = desk.open(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    let end = desk.puppet(&shell, cx);
    end.greet(&["a"]);
    until(cx, |cx| spaces(&shell, cx).len() == 2);
    go(&shell, cx, 1);
    let watch = end.show("running");
    let mut length = 0;
    let mut say = |seq: usize, text: &str| {
        let change = json!({"change": "append", "turn": "1", "item": "1", "text": text});
        end.say(&json!({"type": "changes", "watch": watch["id"],
            "cursor": {"run": "run-1", "seq": seq}, "changes": [change]}));
        length += text.len();
        length
    };
    let there = |cx: &VisualTestContext| read(&shell, cx, |chat, _| chat.reply_length());
    let length = say(2, before);
    until(cx, |cx| there(cx) == length);
    for (i, chunk) in chunks.enumerate() {
        let length = say(i + 3, chunk);
        // It is read off the window's thread, as it is outside of a test.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while there(cx) != length {
            assert!(std::time::Instant::now() < deadline, "chunk {i} never came");
            std::thread::yield_now();
        }
        measure(&mut || cx.run_until_parked());
    }
    cx.update(|_, cx| shell.update(cx, |shell, cx| shell.shutdown(cx)));
}
