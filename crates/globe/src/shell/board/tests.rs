//! These tests act as the host: they send what it would say and read what the
//! window asked of it.
use super::{Board, Need, Place};
use crate::shell::{
    Shell, shared,
    tests::{add_project, click, finish_slide, setup},
};
use globe_engine::board::{By, Entry, Fact, Say, TaskId, Told};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};

mod script;
use script::{Script, posted};

/// A window that is linked to a host, with two spaces.
fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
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

fn board(shell: &Entity<Shell>, cx: &VisualTestContext, space: usize) -> Entity<Board> {
    shell.read_with(cx, |shell, _| shell.spaces[space].board.clone())
}

fn hear(shell: &Entity<Shell>, cx: &mut VisualTestContext, told: impl IntoIterator<Item = Told>) {
    for told in told {
        shell.update(cx, |shell, cx| shell.hear_board(told, cx));
    }
    cx.run_until_parked();
}

/// What the window asked of the host about a space since the last call.
fn said(shell: &Entity<Shell>, cx: &mut VisualTestContext, space: usize) -> Vec<Say> {
    board(shell, cx, space).update(cx, |board, _| std::mem::take(&mut board.said))
}

fn script(shell: &Entity<Shell>, cx: &VisualTestContext, space: usize) -> Script {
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
fn a_mention_is_seen_where_it_was_written(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let mut script = script(&shell, cx, 0);
    let task = script.assign("builder", "Add a health check");
    let here = script.add(By::Main, posted("@sam in the chat", true));
    let there = Fact::Posted {
        task: Some(TaskId(task)),
        text: "@sam in the task".into(),
        needs_user: true,
    };
    let there = script.add(By::Task(TaskId(task)), there);
    let last = script.add(By::Main, posted("@sam once more", true));
    hear(&shell, cx, [script.board()]);
    let board = board(&shell, cx, 0);
    let mut see = |place| board.update(cx, |board, cx| board.see(place, cx));
    // The one in the task holds back what is saved.
    assert_eq!(see(Place::Main), Some(here));
    assert_eq!(see(Place::Main), None);
    assert_eq!(see(Place::Task(TaskId(task))), Some(last));
    assert!(here < there && there < last);
    assert_eq!(needs(&shell, cx, 0), []);
}

#[gpui::test]
fn a_changed_model_or_username_reaches_the_host(cx: &mut TestAppContext) {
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
        [Say::Team { team, user, .. }] => {
            assert_eq!((&team.main.model, user.as_str()), (&model, ""));
        }
        said => panic!("{said:?}"),
    }
    shell.update(cx, |shell, cx| {
        shell.username = "sam".into();
        shell.share_teams(cx);
    });
    for space in [0, 1] {
        let said = said(&shell, cx, space);
        assert!(matches!(&said[..], [Say::Team { user, .. }] if user == "sam"));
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
