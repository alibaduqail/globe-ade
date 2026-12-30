use super::{Board, Need, Place};
use crate::shell::{
    Shell,
    tests::{add_project, click, setup},
};
use globe_engine::board::{By, Fact, Say, TaskId, Told};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
mod actions;
mod cloud;
mod host;
#[cfg(target_os = "macos")]
mod pictures;
pub(in crate::shell) mod script;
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
    let id = shell.read_with(cx, |shell, _| {
        globe_engine::engine::space_id(&shell.spaces[space].project.root)
    });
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
fn a_message_stays_in_its_box_until_the_host_has_it(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    said(&shell, cx, 1);
    cx.simulate_input("Also a test");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("for it");
    assert_eq!(said(&shell, cx, 1), []);
    cx.simulate_keystrokes("enter");
    assert!(said(&shell, cx, 1).is_empty());
    click(cx, "board-confirm");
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
    click(cx, "board-confirm");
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
fn the_board_shortcut_toggles_only_a_local_project(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    cx.simulate_keystrokes("secondary-alt-b");
    assert!(shows(cx, "board-loading"));
    let mut script = script(&shell, cx, 1);
    hear(&shell, cx, [script.board()]);
    assert!(shows(cx, "board-empty"));
    cx.simulate_keystrokes("secondary-alt-b");
    assert!(!shows(cx, "board-empty"));
}

#[gpui::test]
fn choices_are_sent_only_once_even_from_needs_you(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let question = script.add(
        By::Main,
        Fact::Asked {
            text: "Which port?".into(),
            options: vec!["3000".into(), "4000".into()],
        },
    );
    hear(&shell, cx, script.news());
    said(&shell, cx, 1);
    click(cx, "needs");
    click(cx, "answer-3-1");
    click(cx, "answer-3-1");
    let sent = said(&shell, cx, 1);
    let [Say::Did { fact, .. }] = &sent[..] else {
        panic!("{sent:?}");
    };
    assert_eq!(
        *fact,
        Fact::Answered {
            question,
            choice: 1
        }
    );
}

#[gpui::test]
fn a_draft_survives_disconnect_and_switching_tasks(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = script.assign("builder", "Add a health check");
    script.start(task, "task-thread");
    hear(&shell, cx, script.news());
    cx.simulate_input("Main draft");
    click(cx, "task-card-3");
    cx.simulate_input("A task reply");
    assert_eq!(draft(&shell, cx), "A task reply");
    board(&shell, cx, 1).update(cx, |board, cx| board.disconnect(cx));
    cx.run_until_parked();
    assert!(shows(cx, "board-disconnected"));
    cx.simulate_keystrokes("enter");
    assert!(!shows(cx, "board-confirm"));
    hear(&shell, cx, [script.board()]);
    assert_eq!(draft(&shell, cx), "A task reply");
    click(cx, "task-back");
    assert_eq!(draft(&shell, cx), "Main draft");
}

#[gpui::test]
fn an_offscreen_channel_catches_up_only_when_shown(cx: &mut TestAppContext) {
    use crate::work::{Part, count};

    let (shell, mut script, cx) = open_talk(cx);
    let main = shell.read_with(cx, |shell, _| shell.open_channel().unwrap());
    click(cx, "needs");
    let posts = |cx: &VisualTestContext| {
        main.read_with(cx, |channel, _| {
            channel
                .rows
                .iter()
                .filter(|row| matches!(row, super::rows::Row::Post(_)))
                .count()
        })
    };
    let before = posts(cx);
    assert_eq!(before, 2);
    for _ in 0..256 {
        script.add(By::Main, posted("Checking the result.", false));
    }
    let Told::Board { space, entries, .. } = script.board() else {
        unreachable!();
    };
    let drawn = count(Part::MessageRow, || {
        hear(&shell, cx, [Told::Chunk { space, entries }]);
    });
    assert_eq!(drawn, 0);
    assert_eq!(posts(cx), before);
    assert_eq!(
        board(&shell, cx, 1).read_with(cx, |b, _| b.state().unwrap().posts.len()),
        before + 256
    );
    click(cx, "chat-line");
    cx.run_until_parked();
    assert_eq!(
        shell.read_with(cx, |s, _| s.open_channel()),
        Some(main.clone())
    );
    assert_eq!(posts(cx), before + 256);
}

#[gpui::test]
fn changed_memory_needs_a_fresh_preview(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    said(&shell, cx, 1);
    cx.simulate_input("Review the login flow");
    cx.simulate_keystrokes("enter");
    assert!(shows(cx, "board-confirm"));
    script.memory = "Use the test server.".into();
    hear(&shell, cx, [script.memory()]);
    click(cx, "board-confirm");
    assert!(said(&shell, cx, 1).is_empty());
    assert!(shows(cx, "board-confirm"));
    click(cx, "board-confirm");
    assert!(matches!(&said(&shell, cx, 1)[..], [Say::Did { .. }]));
}

#[gpui::test]
fn the_team_editor_saves_supervised_workers_only(cx: &mut TestAppContext) {
    let (shell, _, cx) = open_talk(cx);
    cx.simulate_resize(size(px(1360.), px(1540.)));
    click(cx, "board-team");
    assert!(shows(cx, "team-editor"));
    click(cx, "add-seat");
    cx.simulate_input("Tester");
    click(cx, "profile-save");
    assert!(shows(cx, "team-preview"));
    assert!(!shows(cx, "profile-save"));
    click(cx, "edit-team");
    assert!(shows(cx, "team-editor"));
    click(cx, "profile-save");
    assert!(shell.read_with(cx, |s, _| s.spaces[1].project.team().seats.is_empty()));
    click(cx, "confirm-team");
    let saved = shell.read_with(cx, |s, _| s.spaces[1].project.team());
    assert_eq!(saved.seats.len(), 1);
    assert_eq!(saved.seats[0].title, "Tester");
    assert!(saved.check("").is_ok());
    assert_eq!(
        saved.seats[0].permissions,
        globe_core::runtime::Permissions::Manual
    );
    click(cx, "board-team");
    click(cx, "seat-remove-0");
    click(cx, "profile-cancel");
    assert_eq!(
        shell.read_with(cx, |s, _| s.spaces[1].project.team()),
        saved
    );
}

#[gpui::test]
fn clearing_waits_for_confirmation_and_keeps_memory(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    cx.simulate_resize(size(px(1360.), px(1540.)));
    script.memory = "Keep a small diff".into();
    hear(&shell, cx, [script.memory()]);
    said(&shell, cx, 1);
    click(cx, "board-team");
    click(cx, "clear-board");
    assert!(said(&shell, cx, 1).is_empty());
    click(cx, "confirm-clear");
    let request = said(&shell, cx, 1);
    let [Say::Clear { space, last: 2 }] = &request[..] else {
        panic!("{request:?}");
    };
    hear(
        &shell,
        cx,
        [Told::Cleared {
            space: space.clone(),
        }],
    );
    board(&shell, cx, 1).read_with(cx, |board, _| {
        assert_eq!(board.memory(), "Keep a small diff");
        assert!(board.state().unwrap().posts.is_empty());
    });
}

#[gpui::test]
fn pause_offers_the_owner_a_single_choice(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    said(&shell, cx, 1);
    click(cx, "board-pause");
    assert!(matches!(&said(&shell, cx, 1)[..], [Say::Pause { .. }]));
    let question = script.add(
        By::Globe,
        Fact::Paused {
            why: "Check the recovered history.".into(),
        },
    );
    hear(&shell, cx, script.news());
    assert!(shows(cx, "board-paused"));
    click(cx, "answer-3-0");
    let pending = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = &pending[..] else {
        panic!("{pending:?}");
    };
    assert_eq!(
        *fact,
        Fact::Answered {
            question,
            choice: 0
        }
    );
    script.add_as(id, By::User, fact.clone());
    hear(&shell, cx, script.news());
    assert!(!shows(cx, "board-paused"));
}

#[gpui::test]
fn a_retry_request_is_reviewed_and_sent_to_main(cx: &mut TestAppContext) {
    use globe_engine::board::TaskState;
    let (shell, mut script, cx) = open_talk(cx);
    let id = TaskId(script.assign("builder", "Fix an error"));
    script.add(
        By::Globe,
        Fact::Moved {
            task: id,
            to: TaskState::Blocked,
            text: "Interrupted".into(),
            needs_user: false,
        },
    );
    hear(&shell, cx, script.news());
    said(&shell, cx, 1);
    click(cx, "task-card-3");
    click(cx, "retry-task");
    assert!(said(&shell, cx, 1).is_empty());
    click(cx, "board-confirm");
    let sent = said(&shell, cx, 1);
    assert!(matches!(
        &sent[..],
        [Say::Did {
            fact: Fact::Posted {
                task: None,
                reply: Some(3),
                ..
            },
            ..
        }]
    ));
}
