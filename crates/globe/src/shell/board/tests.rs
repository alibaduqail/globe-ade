//! These tests act as the host: they send what it would say and read what the
//! window asked of it.
use super::{
    Board, Need, Place,
    rows::{Answer, Row, doing},
};
use crate::history::Record;
use crate::shell::{
    Shell, shared,
    tests::{
        add_project, click, finish_slide, setup,
        sidebar::{feed, prompt, question, started},
    },
};
use globe_engine::accounts::Provider;
use globe_engine::board::{Agent, By, End, Entry, Fact, Say, Seat, TaskId, TaskState, Team, Told};
use gpui::{
    Entity, Modifiers, MouseButton, SystemNotificationResponse, TestAppContext, VisualTestContext,
    px, size,
};

mod actions;
pub(in crate::shell) mod script;
use super::Side;
use script::{Script, posted};

/// A window that is linked to a host, with two spaces.
pub(in crate::shell) fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1200.), px(800.)));
    shell.update(cx, |shell, cx| {
        shell.host.pretend();
        cx.notify();
    });
    add_project(cx);
    finish_slide(cx);
    (shell, cx)
}

pub(in crate::shell) fn board(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    space: usize,
) -> Entity<Board> {
    shell.read_with(cx, |shell, _| shell.spaces[space].board.clone())
}

pub(in crate::shell) fn hear(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    told: impl IntoIterator<Item = Told>,
) {
    for told in told {
        shell.update(cx, |shell, cx| shell.hear_board(told, cx));
    }
    cx.run_until_parked();
}

/// What the window asked of the host about a space since the last call.
pub(in crate::shell) fn said(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    space: usize,
) -> Vec<Say> {
    board(shell, cx, space).update(cx, |board, _| std::mem::take(&mut board.said))
}

pub(in crate::shell) fn script(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    space: usize,
) -> Script {
    let id = shell.read_with(cx, |shell, _| shared(&shell.spaces[space].project).id());
    Script::new(id)
}

fn needs(shell: &Entity<Shell>, cx: &VisualTestContext, space: usize) -> Vec<Need> {
    board(shell, cx, space).read_with(cx, |board, _| board.needs())
}

#[gpui::test]
fn each_space_has_a_board_of_its_own(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let (mut one, mut two) = (script(&shell, cx, 0), script(&shell, cx, 1));
    hear(&shell, cx, [one.board(), two.board()]);
    one.add(By::Main, posted("@sam look at this.", true));
    hear(&shell, cx, one.news());
    two.add(By::Main, posted("Nothing for you.", false));
    hear(&shell, cx, two.news());

    assert_eq!(needs(&shell, cx, 0), [Need::Mention(1)]);
    assert_eq!(needs(&shell, cx, 1), []);
    // The window adds the entries as the host does.
    for (space, script) in [(0, &one), (1, &two)] {
        let state = board(&shell, cx, space).read_with(cx, |b, _| b.state().cloned());
        assert_eq!(state.as_ref(), Some(&script.state));
    }
}

#[gpui::test]
fn a_new_link_says_who_works_where_and_sends_again_what_was_not_heard(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let mut script = script(&shell, cx, 0);
    hear(&shell, cx, [script.board()]);
    let board = board(&shell, cx, 0);
    let first = board.update(cx, |b, cx| b.act(posted("One.", false), cx));
    let second = board.update(cx, |b, cx| b.act(posted("Two.", false), cx));
    said(&shell, cx, 0);

    // The host heard the first one, and the link broke before it said so.
    script.add_as(&first, By::User, posted("One.", false));
    board.update(cx, |board, _| board.link());
    assert!(matches!(&said(&shell, cx, 0)[..], [Say::Team { .. }]));
    hear(&shell, cx, [script.board()]);
    let said = said(&shell, cx, 0);
    assert!(matches!(&said[..], [Say::Did { id, .. }] if *id == second));
    board.read_with(cx, |board, _| {
        assert!(!board.waits_for(&first));
        assert!(board.waits_for(&second));
    });
}

#[gpui::test]
fn a_mention_seen_in_the_channel_is_also_seen_in_its_thread(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let mut script = script(&shell, cx, 0);
    let task = script.assign("builder", "Add a health check");
    let here = script.add(By::Main, posted("@sam in the chat", true));
    let there = Fact::Posted {
        task: Some(TaskId(task)),
        text: "@sam in the task".into(),
        needs_user: true,
        reply: None,
    };
    let there = script.add(By::Task(TaskId(task)), there);
    let last = script.add(By::Main, posted("@sam once more", true));
    hear(&shell, cx, [script.board()]);
    let board = board(&shell, cx, 0);
    let mut see = |place| board.update(cx, |board, cx| board.see(place, cx));
    assert_eq!(see(Place::Main), Some(last));
    assert_eq!(see(Place::Main), None);
    assert_eq!(see(Place::Task(TaskId(task))), None);
    assert!(here < there && there < last);
    assert_eq!(needs(&shell, cx, 0), []);
    script.add(
        By::Task(TaskId(task)),
        Fact::Posted {
            task: Some(TaskId(task)),
            text: "@sam another in the task".into(),
            needs_user: true,
            reply: None,
        },
    );
    hear(&shell, cx, script.news());
    assert_eq!(needs(&shell, cx, 0).len(), 1);
    let mut see = |place| board.update(cx, |board, cx| board.see(place, cx));
    assert!(see(Place::Task(TaskId(task))).is_some());
    assert_eq!(see(Place::Main), None);
    assert!(needs(&shell, cx, 0).is_empty());
}

#[gpui::test]
fn a_changed_model_reaches_the_host_and_a_username_every_board(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    for space in [0, 1] {
        said(&shell, cx, space);
    }
    let model = crate::models::Model {
        provider: crate::accounts::Provider::Codex,
        ..Default::default()
    };
    shell.update(cx, |shell, cx| shell.set_default(model.clone(), cx));
    assert_eq!(said(&shell, cx, 0), []);
    match &said(&shell, cx, 1)[..] {
        [Say::Team { team, .. }] => assert_eq!(team.main.model, model),
        said => panic!("{said:?}"),
    }
    let name = Some("sam".into());
    cx.update(|w, cx| shell.update(cx, |shell, cx| shell.hear_name(name, None, w, cx)));
    for space in [0, 1] {
        // The host has it already.
        assert_eq!(said(&shell, cx, space), []);
        let board = board(&shell, cx, space);
        assert_eq!(
            board.read_with(cx, |board, _| board.user().to_owned()),
            "sam"
        );
    }
}

#[gpui::test]
fn an_answer_for_a_space_that_is_gone_is_ignored(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let entry = Entry {
        seq: 1,
        at_ms: 1,
        id: "a".into(),
        by: By::Main,
        fact: posted("Hello", false),
    };
    let space = "elsewhere".to_owned();
    hear(&shell, cx, [Told::Entry { space, entry }]);
    assert!(board(&shell, cx, 0).read_with(cx, |b, _| b.state().is_none()));
    click(cx, "space-0");
}

/// Main Chat over the second space, with a board that already has something in it.
fn open_talk(cx: &mut TestAppContext) -> (Entity<Shell>, Script, &mut VisualTestContext) {
    let (shell, cx) = open(cx);
    let mut script = script(&shell, cx, 1);
    script.add(By::User, posted("Add a health check.", false));
    script.add(By::Main, posted("On it.", false));
    hear(&shell, cx, [script.board()]);
    click(cx, "talk");
    (shell, script, cx)
}

#[gpui::test]
fn a_quiet_task_update_and_drop_reason_show_in_main_chat(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = TaskId(script.assign("builder", "Health check"));
    script.start(task.0, "builder-chat");
    let note = script.add(
        By::Globe,
        Fact::Ended {
            who: Agent::Task(task),
            how: End::Failed,
            why: String::new(),
        },
    );
    let update = script.add(
        By::Task(task),
        Fact::Posted {
            task: Some(task),
            text: "I checked the database.".into(),
            needs_user: false,
            reply: None,
        },
    );
    let reason = script.add(
        By::Main,
        Fact::Moved {
            task,
            to: TaskState::Dropped,
            text: "The fix landed elsewhere.".into(),
            needs_user: false,
        },
    );
    hear(&shell, cx, script.news());
    let board = board(&shell, cx, 1);
    board.read_with(cx, |board, _| {
        let rows = |place| super::rows::rows(board, place, &jiff::tz::TimeZone::UTC);
        for place in [Place::Main, Place::Task(task)] {
            let rows = rows(place);
            for seq in [update, reason] {
                assert!(
                    rows.iter()
                        .any(|row| matches!(row, Row::Post(line) if line.seq == seq))
                );
            }
            let has_note = rows
                .iter()
                .any(|row| matches!(row, Row::Note { seq, .. } if *seq == note));
            assert_eq!(has_note, place == Place::Task(task));
        }
        assert!(board.needs().is_empty());
    });
}

fn draft(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |shell, cx| {
        shell.open_channel().unwrap().read(cx).draft(cx).to_string()
    })
}

pub(in crate::shell) fn shows(cx: &mut VisualTestContext, selector: &str) -> bool {
    let selector = Box::leak(selector.to_owned().into_boxed_str());
    cx.debug_bounds(selector).is_some()
}

#[gpui::test]
fn main_chat_is_there_only_with_a_host(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    assert!(!shows(cx, "talk"));
    cx.simulate_keystrokes("secondary-shift-m");
    assert!(!shows(cx, "main-chat"));
    shell.update(cx, |shell, cx| {
        shell.host.pretend();
        cx.notify();
    });
    cx.simulate_keystrokes("secondary-shift-m");
    assert!(shows(cx, "main-chat") && shows(cx, "board-loading"));
    let mut script = script(&shell, cx, 0);
    hear(&shell, cx, [script.board()]);
    assert!(shows(cx, "board-empty"));
    cx.simulate_keystrokes("secondary-shift-m");
    assert!(!shows(cx, "main-chat"));
}

#[gpui::test]
fn a_message_stays_in_its_box_until_the_host_has_it(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    said(&shell, cx, 1);
    cx.simulate_input("Also a test");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("for it");
    assert_eq!(said(&shell, cx, 1), []);
    cx.simulate_keystrokes("enter");
    let said_now = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = &said_now[..] else {
        panic!("{said_now:?}");
    };
    assert_eq!(*fact, posted("Also a test\nfor it", false));
    assert_eq!(draft(&shell, cx), "Also a test\nfor it");
    assert!(!shows(cx, "post-3"));

    // What is typed meanwhile is the start of the next one.
    cx.simulate_input(" and more");
    script.add_as(id, By::User, fact.clone());
    hear(&shell, cx, script.news());
    assert!(shows(cx, "post-3"));
    assert_eq!(draft(&shell, cx), "and more");
}

#[gpui::test]
fn a_refused_message_comes_back_with_the_reason(cx: &mut TestAppContext) {
    let (shell, script, cx) = open_talk(cx);
    said(&shell, cx, 1);
    cx.simulate_input("Hello");
    cx.simulate_keystrokes("enter");
    let Some(Say::Did { id, .. }) = said(&shell, cx, 1).pop() else {
        panic!("nothing was sent");
    };
    hear(
        &shell,
        cx,
        [script.refuse(Some(id), "The disk may be full.")],
    );
    assert!(shows(cx, "board-refused"));
    assert_eq!(draft(&shell, cx), "Hello");
    cx.simulate_keystrokes("enter");
    assert!(!shows(cx, "board-refused"));
    assert_eq!(said(&shell, cx, 1).len(), 1);
}

#[gpui::test]
fn a_new_link_replaces_the_board_and_leaves_the_draft(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    cx.simulate_input("Half a thought");
    script.add(By::Main, posted("Done while you were away.", false));
    hear(&shell, cx, [script.board()]);
    assert!(shows(cx, "post-3"));
    assert_eq!(draft(&shell, cx), "Half a thought");
}

#[gpui::test]
fn unsent_text_is_saved_until_the_host_has_it(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |shell, _| shell.preferences = Some(file.clone()));
    let saved = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(crate::shell::RESTS);
        cx.run_until_parked();
        let saved = crate::spaces::Settings::load(&file).unwrap();
        saved.projects[1].drafts.clone()
    };
    cx.simulate_input("Half a thought");
    assert_eq!(saved(cx), [(0, "Half a thought".to_owned())].into());

    // The next window makes its views from what was saved.
    shell.update(cx, |shell, _| shell.spaces[1].places.clear());
    click(cx, "talk");
    assert_eq!(draft(&shell, cx), "Half a thought");
    cx.simulate_input(" more");
    cx.simulate_keystrokes("enter");
    let text = "Half a thought more";
    assert_eq!(saved(cx), [(0, text.to_owned())].into());
    let said = said(&shell, cx, 1);
    let Some(Say::Did { id, .. }) = said.last() else {
        panic!("{said:?}")
    };
    script.add_as(id, By::User, posted(text, false));
    hear(&shell, cx, script.news());
    assert_eq!(draft(&shell, cx), "");
    assert_eq!(saved(cx), Default::default());
}

#[gpui::test]
fn boxes_change_the_space_and_letters_leave_main_chat(cx: &mut TestAppContext) {
    let (shell, _, cx) = open_talk(cx);
    cx.simulate_input("For the second space");
    let at = |shell: &Entity<Shell>, cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| (shell.active, shell.talk.is_some()))
    };
    click(cx, "space-box-0");
    assert_eq!(at(&shell, cx), (0, true));
    assert_eq!(draft(&shell, cx), "");
    click(cx, "space-box-1");
    assert_eq!(draft(&shell, cx), "For the second space");
    // The letters of the space that is active leave too, and don't open its profile.
    click(cx, "space-1");
    assert_eq!(at(&shell, cx), (1, false));
    assert!(shell.read_with(cx, |shell, _| shell.panel.is_none()));
    click(cx, "talk");
    click(cx, "space-0");
    finish_slide(cx);
    assert_eq!(at(&shell, cx), (0, false));
}

#[gpui::test]
fn a_question_takes_one_answer_and_shows_it(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let ask = |script: &mut Script, text: &str| {
        let options = ["Yes".to_owned(), "No".to_owned()].to_vec();
        let text = text.into();
        script.add(By::Main, Fact::Asked { text, options })
    };
    let first = ask(&mut script, "Merge it?");
    hear(&shell, cx, script.news());
    said(&shell, cx, 1);

    // Another question takes the place of this one while the button is down.
    let button = cx.debug_bounds("answer-3-1").unwrap().center();
    cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::default());
    let answered = Fact::Answered {
        question: first,
        choice: 0,
    };
    script.add_as("phone", By::User, answered);
    let second = ask(&mut script, "Push it?");
    hear(&shell, cx, script.news());
    let replacement = cx.debug_bounds("answer-5-1").unwrap();
    cx.simulate_mouse_up(
        replacement.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::default());
    assert_eq!(said(&shell, cx, 1), []);

    click(cx, "answer-5-1");
    click(cx, "answer-5-0");
    let said_now = said(&shell, cx, 1);
    let [Say::Did { fact, id, .. }] = &said_now[..] else {
        panic!("{said_now:?}");
    };
    let answer = Fact::Answered {
        question: second,
        choice: 1,
    };
    assert_eq!(*fact, answer);
    script.add_as(id, By::User, answer);
    hear(&shell, cx, script.news());
    let rows = shell.read_with(cx, |shell, cx| {
        shell.open_channel().unwrap().read(cx).rows.clone()
    });
    let chosen = |seq, at| {
        rows.iter().any(|row| {
        matches!(row, Row::Post(line) if line.seq == seq && line.joined && line.answer == Some(Answer::Chosen(at)))
    })
    };
    assert!(chosen(first, 0) && chosen(second, 1));
}

#[gpui::test]
fn a_task_is_one_card_that_opens_its_thread(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = script.assign("builder", "Health check");
    script.start(task, "no-such-chat");
    let id = TaskId(task);
    let report = |to, text: &str| Fact::Moved {
        task: id,
        to,
        text: text.into(),
        needs_user: false,
    };
    script.add(By::Task(id), report(TaskState::Ready, "Added GET /health."));
    hear(&shell, cx, script.news());
    let rows = shell.read_with(cx, |shell, cx| {
        shell.open_channel().unwrap().read(cx).rows.clone()
    });
    let cards: Vec<_> = rows
        .iter()
        .filter_map(|row| match row {
            Row::Post(line) => line.thread.as_ref(),
            _ => None,
        })
        .collect();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, id);
    assert_eq!(cards[0].state, TaskState::Ready);
    assert!(cards[0].working);
    assert_eq!(cards[0].replies, 1);
    assert_eq!(
        rows.len(),
        5,
        "a day, three posts and the assignment: {rows:?}"
    );

    click(cx, "task-card-3");
    assert!(shows(cx, "task-thread"));
    assert!(shows(cx, "task-prompt"));
    assert!(shows(cx, "open-task-chat"));
    cx.simulate_input("Nice");
    said(&shell, cx, 1);
    cx.simulate_keystrokes("enter");
    let said_now = said(&shell, cx, 1);
    assert!(
        matches!(&said_now[..], [Say::Did { fact: Fact::Posted { task: Some(to), .. }, .. }] if *to == id)
    );

    // Dropping asks once.
    click(cx, "drop-task");
    click(cx, "drop-no");
    assert_eq!(said(&shell, cx, 1), []);
    click(cx, "drop-task");
    click(cx, "drop-yes");
    let said_now = said(&shell, cx, 1);
    let [Say::Did { fact, .. }] = &said_now[..] else {
        panic!("{said_now:?}");
    };
    assert_eq!(*fact, report(TaskState::Dropped, ""));
    script.add(By::User, fact.clone());
    hear(&shell, cx, script.news());
    assert!(shows(cx, "task-closed") && !shows(cx, "board-composer"));
    click(cx, "task-back");
    assert!(shows(cx, "main-chat"));
}

#[gpui::test]
fn a_mention_is_seen_only_in_front_of_the_user(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |shell, _| shell.preferences = Some(file.clone()));
    cx.deactivate_window();
    let seq = script.add(By::Main, posted("@sam it is ready", true));
    hear(&shell, cx, script.news());
    assert_eq!(needs(&shell, cx, 1), [Need::Mention(seq)]);
    assert!(!file.exists());
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(needs(&shell, cx, 1), []);
    let saved = crate::spaces::Settings::load(&file).unwrap();
    assert_eq!((saved.projects[0].seen, saved.projects[1].seen), (0, seq));
}

#[gpui::test]
fn a_question_reaches_a_user_who_is_in_another_app(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let ask = |script: &mut Script, text: &str| {
        let options = ["Yes".to_owned(), "No".to_owned()].to_vec();
        let text = text.into();
        script.add(By::Main, Fact::Asked { text, options })
    };
    script.begin(Agent::Main, "main");
    hear(&shell, cx, script.news());
    let first = ask(&mut script, "Merge the secret plan?");
    hear(&shell, cx, script.news());
    assert!(cx.shown_system_notifications().is_empty(), "it is in front");

    click(cx, "space-0");
    finish_slide(cx);
    cx.deactivate_window();
    cx.run_until_parked();
    // A new link sends all of it again, which is no news.
    hear(&shell, cx, [script.board()]);
    assert!(cx.shown_system_notifications().is_empty());
    let second = ask(&mut script, "Push it?");
    hear(&shell, cx, script.news());
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    let project = shell.read_with(cx, |s, _| s.spaces[1].project.name());
    assert_eq!(shown[0].title, "Claude Orchestrator");
    assert_eq!(shown[0].body, format!("Needs you · {project}"));

    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: shown[0].tag.clone(),
        action_id: None,
    });
    cx.run_until_parked();
    assert!(shows(cx, "needs-page"));
    // One that was answered elsewhere takes its notification along.
    cx.deactivate_window();
    ask(&mut script, "Tag it?");
    hear(&shell, cx, script.news());
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    for question in [first, second, second + 1] {
        let choice = 0;
        script.add(By::User, Fact::Answered { question, choice });
    }
    hear(&shell, cx, script.news());
    assert!(cx.delivered_system_notifications().is_empty());
}

#[gpui::test]
fn main_chat_and_its_box_fit_a_small_window(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    script.add(By::Main, posted(&"word ".repeat(3_200), false));
    let long = "a-very-long-name-for-an-agent".repeat(3);
    script.assign(&long, &"An endless title ".repeat(7));
    hear(&shell, cx, script.news());
    let card = cx.debug_bounds("card").unwrap();
    let composer = cx.debug_bounds("board-composer").unwrap();
    assert!(card.contains(&composer.origin) && card.contains(&composer.bottom_right()));
    let shown = cx.debug_bounds("task-card-4").unwrap();
    assert!(shown.right() < card.right() && shown.bottom() < composer.top());
}

#[gpui::test]
fn needs_you_gathers_every_space_and_answers_there(cx: &mut TestAppContext) {
    let (shell, mut two, cx) = open_talk(cx);
    let mut one = script(&shell, cx, 0);
    let task = one.assign("builder", "Health check");
    let mention = Fact::Posted {
        task: Some(TaskId(task)),
        text: "@sam which port?".into(),
        needs_user: true,
        reply: None,
    };
    one.add(By::Task(TaskId(task)), mention);
    hear(&shell, cx, [one.board()]);
    click(cx, "needs");
    assert!(shows(cx, "needs-space-0") && shows(cx, "need-2"));
    assert!(!shows(cx, "needs-space-1"));

    let options = ["Yes".to_owned(), "No".to_owned()].to_vec();
    let text = "Merge it?".into();
    let asked = two.add(By::Main, Fact::Asked { text, options });
    hear(&shell, cx, two.news());
    assert!(shows(cx, "needs-space-1"));
    said(&shell, cx, 1);
    click(cx, "answer-3-0");
    let said_now = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = &said_now[..] else {
        panic!("{said_now:?}");
    };
    let choice = 0;
    assert_eq!(
        *fact,
        Fact::Answered {
            question: asked,
            choice
        }
    );
    two.add_as(id, By::User, fact.clone());
    hear(&shell, cx, two.news());
    assert!(!shows(cx, "needs-space-1"));

    // The mention is in the thread of a task in the other space.
    cx.update(|window, _| window.activate_window());
    click(cx, "need-open-2");
    assert!(shows(cx, "task-thread"));
    assert_eq!(shell.read_with(cx, |shell, _| shell.active), 0);
    assert_eq!(needs(&shell, cx, 0), []);
    click(cx, "needs");
    assert!(shows(cx, "needs-empty"));
}

#[gpui::test]
fn a_chat_that_waits_for_a_permission_is_listed_and_opens(cx: &mut TestAppContext) {
    let (shell, _, cx) = open_talk(cx);
    let chat = shell.read_with(cx, |shell, _| shell.spaces[0].threads[0].clone());
    feed(&chat, cx, vec![prompt(), started(), question()]);
    assert!(shows(cx, "needs-badge"));
    click(cx, "needs");
    click(cx, "need-thread");
    shell.read_with(cx, |shell, _| {
        assert_eq!((shell.active, shell.talk), (0, None));
        assert_eq!(shell.spaces[0].threads[shell.spaces[0].selected], chat);
    });
}

#[gpui::test]
fn threads_open_beside_the_chat_and_are_kept_for_each_space(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = script.assign("builder", "Health check");
    hear(&shell, cx, script.news());
    let row = format!("side-task-{task}");
    click(cx, "space-1");
    let side = |shell: &Entity<Shell>, cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| shell.side())
    };
    click(cx, "threads");
    assert!(shows(cx, &row) && shows(cx, "composer"));
    let [chat, panel] = ["composer", "threads-panel"].map(|id| cx.debug_bounds(id).unwrap());
    assert!(chat.right() <= panel.left());
    click(cx, "side-task-3");
    assert!(shows(cx, "task-thread") && shows(cx, "task-prompt"));

    // The box in the panel is the one that Main Chat shows for this task.
    cx.simulate_input("From the panel");
    click(cx, "talk");
    click(cx, "task-line-3");
    assert_eq!(draft(&shell, cx), "From the panel");
    click(cx, "space-1");
    assert_eq!(side(&shell, cx), Some(Side::Task(TaskId(task))));

    click(cx, "space-0");
    finish_slide(cx);
    assert_eq!(side(&shell, cx), None);
    cx.simulate_keystrokes("secondary-shift-t");
    assert!(shows(cx, "side-empty"));
    click(cx, "space-1");
    finish_slide(cx);
    assert!(shows(cx, "task-thread"));
    click(cx, "task-back");
    assert!(shows(cx, &row));
    cx.simulate_keystrokes("escape");
    assert_eq!(side(&shell, cx), None);
    // The chat has the keyboard again.
    cx.simulate_input("back");
    shell.read_with(cx, |shell, cx| {
        let space = &shell.spaces[1];
        assert_eq!(
            space.threads[space.selected].read(cx).summary().title,
            "back"
        );
    });
}

#[gpui::test]
fn in_a_narrow_window_threads_cover_the_chat(cx: &mut TestAppContext) {
    let (shell, _, cx) = open_talk(cx);
    click(cx, "space-1");
    cx.simulate_resize(size(px(720.), px(500.)));
    click(cx, "threads");
    assert!(shows(cx, "side-empty") && !shows(cx, "composer"));
    // Whatever the user opens next has to be on screen.
    click(cx, "new-thread");
    assert!(shows(cx, "composer") && !shows(cx, "threads-panel"));
    assert_eq!(shell.read_with(cx, |shell, _| shell.side()), None);
}

#[gpui::test]
fn the_main_agent_has_a_row_of_its_own(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    click(cx, "space-1");
    click(cx, "main-agent");
    assert!(shows(cx, "main-chat"), "it has no chat yet");
    click(cx, "space-1");

    // The host starts the main agent in a thread of its own.
    let (agent, root) = shell.read_with(cx, |shell, _| {
        let mut record = Record::new(shell.spaces[1].project.root.clone());
        record.title = "Main".into();
        record.seat = Some(Default::default());
        (record.id.clone(), record)
    });
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            let space = &shell.spaces[1];
            let chat = shell.chat(root, &space.project, space.home(), window, cx);
            shell.spaces[1].threads.push(chat);
        });
    });
    script.begin(Agent::Main, &agent);
    hear(&shell, cx, script.news());
    let listed = |cx: &mut VisualTestContext| {
        let last = shell.read_with(cx, |shell, _| shell.spaces[1].threads.len() - 1);
        shows(cx, &format!("thread-{last}"))
    };
    assert!(!listed(cx));
    click(cx, "main-agent");
    shell.read_with(cx, |shell, cx| {
        let space = &shell.spaces[1];
        assert_eq!(space.threads[space.selected].read(cx).id(), agent);
        assert_eq!(shell.talk, None);
    });

    // Once another takes over, nothing else leads to the first one's chat.
    assert!(!listed(cx));
    let ended = Fact::Ended {
        who: Agent::Main,
        how: End::Done,
        why: String::new(),
    };
    script.add(By::Globe, ended);
    script.begin(Agent::Main, "another");
    hear(&shell, cx, script.news());
    assert!(listed(cx));
}

#[gpui::test]
fn the_host_hears_of_a_repository_made_while_the_space_was_open(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let project = tempfile::tempdir().unwrap();
    let folders = vec![project.path().to_owned()];
    cx.update(|w, cx| shell.update(cx, |shell, cx| shell.open_folders(folders, w, cx)));
    finish_slide(cx);
    click(cx, "talk");
    said(&shell, cx, 2);
    let come_back = |cx: &mut VisualTestContext| {
        cx.deactivate_window();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        said(&shell, cx, 2)
    };
    assert_eq!(come_back(cx), []);
    let mut git = std::process::Command::new("git");
    let made = git.args(["init", "-q"]).arg(project.path()).status();
    assert!(made.unwrap().success());
    assert!(matches!(&come_back(cx)[..], [Say::Team { .. }]));
    assert_eq!(come_back(cx), []);
}

#[gpui::test]
fn a_task_without_a_chat_yet_is_starting(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = TaskId(script.assign("builder", "Health check"));
    let took = Fact::Took {
        to: Agent::Task(task),
        seat: Default::default(),
        starts: true,
        entries: Vec::new(),
    };
    let step = script.add(By::Globe, took);
    hear(&shell, cx, script.news());
    let now = |cx: &VisualTestContext| {
        let board = board(&shell, cx, 1);
        board.read_with(cx, |board, _| doing(board, task, board.task(task).unwrap()))
    };
    assert_eq!(now(cx), "Starting");
    click(cx, "task-card-3");
    assert!(!shows(cx, "open-task-chat"));
    let thread = "a-chat".into();
    script.add(By::Globe, Fact::Carried { step, thread });
    hear(&shell, cx, script.news());
    assert_eq!(now(cx), "Working");
    assert!(shows(cx, "open-task-chat"));
}

#[gpui::test]
fn a_memory_that_the_host_cannot_read_is_not_saved_over(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    // A team that was refused says nothing about the memory.
    hear(&shell, cx, [script.board(), script.refuse(None, "No.")]);
    let board = board(&shell, cx, 1);
    let unreadable =
        |cx: &VisualTestContext| board.read_with(cx, |board, _| board.memory_unreadable());
    assert!(!unreadable(cx));
    script.readable = false;
    hear(&shell, cx, [script.board()]);
    assert!(unreadable(cx));
    said(&shell, cx, 1);
    board.update(cx, |board, cx| {
        board.save_memory("Mine".into(), "".into(), cx)
    });
    assert_eq!(said(&shell, cx, 1), []);
    // It can be read again.
    script.memory = "Theirs".into();
    hear(&shell, cx, [script.memory()]);
    assert!(!unreadable(cx));
}

#[gpui::test]
fn a_mention_leaves_once_the_user_answered_there(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = TaskId(script.assign("builder", "Health check"));
    let within = |text: String, needs_user| Fact::Posted {
        task: Some(task),
        text,
        needs_user,
        reply: None,
    };
    // A report as long as agents write them stays small in the list.
    let report = format!("@sam it is done.\n\n{}", "- One more line\n".repeat(40));
    let by = By::Task(task);
    let mention = script.add(by, within(report, true));
    let options = vec!["Yes".to_owned()];
    let text = "Merge it?".into();
    let question = script.add(By::Main, Fact::Asked { text, options });
    cx.deactivate_window();
    hear(&shell, cx, script.news());
    click(cx, "needs");
    let row = cx.debug_bounds("need-4").unwrap();
    assert!(row.size.height < px(180.), "{row:?}");
    // The answer comes from a phone, in the task's thread.
    script.add(By::User, within("Thanks".into(), false));
    hear(&shell, cx, script.news());
    assert!(mention < question);
    assert_eq!(needs(&shell, cx, 1), [Need::Question(question)]);
}

#[gpui::test]
fn posts_in_a_row_show_their_author_once(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    script.add(By::Main, posted("The fix is in.", false));
    script.now += 10 * 60_000;
    script.add(By::Main, posted("And the tests pass.", false));
    let task = script.assign("builder", "Health check");
    let (branch, folder) = ("globe/health".into(), "/tmp/health".into());
    let task = TaskId(task);
    let placed = Fact::Placed {
        task,
        branch,
        folder,
    };
    script.add(By::Globe, placed);
    hear(&shell, cx, script.news());
    let joined = shell.read_with(cx, |shell, cx| {
        let channel = shell.open_channel().unwrap();
        let rows = channel.read(cx).rows.iter().filter_map(|row| match row {
            Row::Post(line) => Some(line.joined),
            _ => None,
        });
        rows.collect::<Vec<_>>()
    });
    assert_eq!(joined, [false, false, true, false, true]);
    click(cx, "task-card-5");
    assert!(shows(cx, "task-branch"));
}

#[gpui::test]
fn an_agent_goes_by_the_seat_it_runs_as(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let mut seat = Seat {
        name: "builder".into(),
        title: "Builder".into(),
        ..Seat::default()
    };
    let mut team = Team {
        seats: vec![seat.clone()],
        ..Team::default()
    };
    let board = board(&shell, cx, 1);
    let set = |team: &Team, cx: &mut VisualTestContext| {
        board.update(cx, |board, cx| board.set_team(team.clone(), "sam", cx));
    };
    let label = |id, cx: &VisualTestContext| {
        board.read_with(cx, |board, _| board.label(Agent::Task(TaskId(id))))
    };
    set(&team, cx);
    script.team = team.clone();
    let task = script.assign("builder", "Health check");
    hear(&shell, cx, script.news());
    assert_eq!(label(task, cx), "Claude Builder");
    script.start(task, "health-chat");
    hear(&shell, cx, script.news());

    // The one that works now is still Claude's.
    seat.model.provider = Provider::Codex;
    team.seats = vec![seat];
    set(&team, cx);
    assert_eq!(label(task, cx), "Claude Builder");
    let next = script.assign("builder-2", "Docs");
    hear(&shell, cx, script.news());
    assert_eq!(label(next, cx), "Codex Builder (2)");
    team.seats.clear();
    set(&team, cx);
    assert_eq!(label(next, cx), "builder-2");

    // The logo changes in the middle of a run of posts, so the name comes again.
    script.begin(Agent::Main, "one");
    script.add(By::Main, posted("One.", false));
    let (who, how, why) = (Agent::Main, End::Done, String::new());
    script.add(By::Globe, Fact::Ended { who, how, why });
    script.team.main.model.provider = Provider::Codex;
    script.begin(Agent::Main, "two");
    script.add(By::Main, posted("Two.", false));
    script.add(By::Main, posted("Three.", false));
    hear(&shell, cx, script.news());
    let joined = shell.read_with(cx, |shell, cx| {
        let rows = &shell.open_channel().unwrap().read(cx).rows;
        let rows = rows.iter().filter_map(|row| match row {
            Row::Post(line) => Some(line.joined),
            _ => None,
        });
        rows.collect::<Vec<_>>()
    });
    assert_eq!(joined[joined.len() - 3..], [false, false, true]);
}

#[gpui::test]
fn a_mention_in_a_row_keeps_the_column_of_the_post_above(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    script.add(By::Main, posted("Done.", false));
    script.add(By::Main, posted("@sam have a look.", true));
    hear(&shell, cx, script.news());
    let left = |cx: &mut VisualTestContext, id| cx.debug_bounds(id).unwrap().left();
    assert_eq!(left(cx, "words-4"), left(cx, "words-3"));
    assert!(left(cx, "mention-4") < left(cx, "words-4"));
}
