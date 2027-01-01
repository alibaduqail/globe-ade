//! When GitHub is asked, and what becomes of its answers.
use super::{Answer, Why};
use crate::{
    history::{Listing, Record},
    shell::{Shell, tests::setup},
};
use globe_core::git::{
    Worktree,
    github::{Asked, Checks, PullRequest, Stage},
};
use gpui::{BackgroundExecutor, Entity, Task, TestAppContext, VisualTestContext, px, size};
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, time::Duration};

thread_local! {
    /// Each question, and what the next ones get.
    static ASKED: RefCell<Vec<Vec<Asked>>> = const { RefCell::new(Vec::new()) };
    static SAYS: RefCell<Option<Answer>> = const { RefCell::new(None) };
}

fn fake(_: PathBuf, branches: Vec<Asked>, _: &BackgroundExecutor) -> Task<Answer> {
    ASKED.with_borrow_mut(|asked| asked.push(branches));
    Task::ready(SAYS.with_borrow(|says| says.clone().unwrap_or(Ok(BTreeMap::new()))))
}

fn questions() -> Vec<Vec<Asked>> {
    ASKED.take()
}

fn pull(stage: Stage, checks: Checks) -> PullRequest {
    PullRequest {
        number: 7,
        stage,
        checks,
        head: "abc".into(),
    }
}

/// GitHub says this about the branch `one`, and nothing about any other.
fn says(pull: Option<PullRequest>) {
    SAYS.set(Some(Ok([("one".to_owned(), pull)].into())));
}

/// Two saved threads with copies, on the branches `one` and `two`.
fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    shell.update(w, |s, _| s.pulls.ask = fake);
    let root = shell.read_with(w, |s, _| s.spaces[0].project.root.clone());
    let records = ["one", "two"].map(|branch| {
        let mut record = Record::new(root.clone());
        record.title = branch.into();
        record.session.import_exchange("Hi".into(), "Hello".into());
        record.touch();
        let tree = Worktree {
            branch: branch.into(),
            start: "0".repeat(40),
            base: Some("main".into()),
            subdir: "".into(),
            sparse: None,
            companions: Vec::new(),
            from_remote: false,
        };
        record.in_worktree(tree)
    });
    let listing = Listing {
        records: records.into(),
        ..Default::default()
    };
    w.update(|window, cx| shell.update(cx, |s, cx| s.list_threads(0, Ok(listing), window, cx)));
    wait(w, 60);
    questions();
    (shell, w)
}

fn wait(w: &mut VisualTestContext, seconds: u64) {
    w.executor().advance_clock(Duration::from_secs(seconds));
    w.run_until_parked();
}

fn look(shell: &Entity<Shell>, w: &mut VisualTestContext, why: Why) {
    shell.update(w, |s, cx| s.look_for_pulls(why, cx));
    w.run_until_parked();
}

fn known(shell: &Entity<Shell>, w: &VisualTestContext, title: &str) -> Option<PullRequest> {
    shell.read_with(w, |s, cx| {
        let mut threads = s.spaces[0].threads.iter().map(|chat| chat.read(cx));
        let chat = threads.find(|chat| chat.summary().title == title).unwrap();
        s.engine.thread(chat.id()).unwrap().read(|t| {
            let pull = t.summary().pull;
            pull.map(|pull| pull.into_owned())
        })
    })
}

#[gpui::test]
fn one_question_covers_a_project_and_the_rest_waits_its_turn(cx: &mut TestAppContext) {
    let (shell, w) = open(cx);
    look(&shell, w, Why::Reply);
    let mut asked = questions();
    asked[0].sort();
    let both = ["one", "two"].map(|name| (name.to_owned(), false));
    assert_eq!(asked, [both]);
    // Replies that end soon after are not forgotten. They share one more question.
    look(&shell, w, Why::Reply);
    look(&shell, w, Why::Time);
    assert!(questions().is_empty());
    wait(w, 20);
    assert_eq!(questions().len(), 1);
    // Whoever has just pushed sees it at once.
    look(&shell, w, Why::Published);
    assert_eq!(questions().len(), 1);
}

#[gpui::test]
fn an_answer_changes_only_what_was_asked_about(cx: &mut TestAppContext) {
    let (shell, w) = open(cx);
    let merged = pull(Stage::Merged, Checks::Passed);
    says(Some(merged.clone()));
    look(&shell, w, Why::Published);
    assert_eq!(known(&shell, w, "one"), Some(merged.clone()));
    assert_eq!(known(&shell, w, "two"), None);
    // Git forgot the branch that GitHub deleted, so nobody asks about it any more.
    SAYS.set(Some(Ok(BTreeMap::new())));
    look(&shell, w, Why::Published);
    assert_eq!(known(&shell, w, "one"), Some(merged.clone()));
    // Without a network, the old answer stays, and nobody asks for a while.
    SAYS.set(Some(Err("offline".into())));
    look(&shell, w, Why::Published);
    assert_eq!(known(&shell, w, "one"), Some(merged));
    questions();
    look(&shell, w, Why::Time);
    wait(w, 120);
    assert!(questions().is_empty());
    // The branch is there, and the pull request isn't.
    says(None);
    look(&shell, w, Why::Published);
    assert_eq!(known(&shell, w, "one"), None);
}

#[gpui::test]
fn late_answers_cannot_replace_a_newer_pull_or_postpone_the_next_poll(cx: &mut TestAppContext) {
    let (shell, w) = open(cx);
    shell.update(w, |s, _| {
        s.pulls.ask = |project, branches, executor| {
            let answer = fake(project, branches, executor);
            let delay = executor.timer(Duration::from_secs(1));
            executor.spawn(async move {
                delay.await;
                answer.await
            })
        };
    });
    says(Some(pull(Stage::Open, Checks::Running)));
    look(&shell, w, Why::Published);
    SAYS.set(Some(Err("offline".into())));
    look(&shell, w, Why::Published);

    shell.update(w, |s, _| s.pulls.ask = fake);
    let merged = pull(Stage::Merged, Checks::Passed);
    says(Some(merged.clone()));
    look(&shell, w, Why::Published);
    assert_eq!(questions().len(), 3);
    assert_eq!(known(&shell, w, "one"), Some(merged.clone()));
    wait(w, 1);
    assert_eq!(known(&shell, w, "one"), Some(merged));
    wait(w, 19);
    look(&shell, w, Why::Time);
    assert_eq!(questions().len(), 1);
}

#[gpui::test]
fn running_checks_are_asked_about_until_they_have_ended(cx: &mut TestAppContext) {
    let (shell, w) = open(cx);
    w.update(|window, _| window.activate_window());
    // GitHub needs a moment before it knows of any checks.
    says(Some(pull(Stage::Open, Checks::None)));
    look(&shell, w, Why::Published);
    questions();
    wait(w, 60);
    assert_eq!(questions().len(), 1);
    says(Some(pull(Stage::Open, Checks::Running)));
    for _ in 0..5 {
        wait(w, 60);
        assert_eq!(questions().len(), 1);
    }
    says(Some(pull(Stage::Open, Checks::Passed)));
    wait(w, 60);
    questions();
    wait(w, 300);
    assert!(questions().is_empty());
    let passed = known(&shell, w, "one").unwrap();
    assert_eq!(passed.checks, Checks::Passed);
}
