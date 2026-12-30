//! What a change may cost. These tests count work instead of timing it, so a
//! busy machine can't fail them and a slow change can't pass them.
use super::{add_project, click, finish_slide, setup};
use crate::{
    history::{Listing, Record},
    live::Live,
    models::Catalog,
    shell::Shell,
    work::{Part, count},
};
use globe_core::{
    git::github::{Checks, PullRequest, Stage},
    session::{BlockId, BlockKind, Command, Event},
};
use globe_engine::thread::Action;
use gpui::{BorrowAppContext, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_component::input::TextareaState;
use std::{cell::Cell, rc::Rc};

/// A window on one space, wide enough for the sidebar and a chat.
fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    (shell, cx)
}

/// Saved threads with `turns` answered prompts each, last used in 1970.
fn records(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    count: usize,
    turns: usize,
) -> Vec<Record> {
    let root = shell.read_with(cx, |s, _| s.spaces[0].project.root.clone());
    let record = |i| {
        let mut record = Record::new(root.clone());
        record.title = format!("Thread {i}");
        for turn in 0..turns {
            let reply = "A paragraph.\n\nAnother one.".to_owned();
            record
                .session
                .import_exchange(format!("Prompt {turn}"), reply);
        }
        record.updated_ms = 1;
        record
    };
    (0..count).map(record).collect()
}

/// Hands saved threads to the first space, as reading them from disk does.
fn list(shell: &Entity<Shell>, cx: &mut VisualTestContext, records: Vec<Record>) {
    let listing = Listing {
        records,
        ..Default::default()
    };
    cx.update(|window, cx| shell.update(cx, |s, cx| s.list_threads(0, Ok(listing), window, cx)));
    cx.run_until_parked();
}

fn publish(cx: &mut VisualTestContext) {
    cx.update(|_, cx| cx.update_global(|_: &mut Catalog, _| ()));
    cx.run_until_parked();
}

fn redraw(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

#[gpui::test]
fn a_saved_thread_builds_no_views_until_it_is_opened(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let built = [0; 2].map(|_| Rc::new(Cell::new(0)));
    let [fields, transcripts] = built.clone();
    cx.update(|_, cx| {
        cx.observe_new::<TextareaState>(move |_, _, _| fields.set(fields.get() + 1))
            .detach();
        cx.observe_new::<Live>(move |_, _, _| transcripts.set(transcripts.get() + 1))
            .detach();
    });
    let saved = records(&shell, cx, 100, 1);
    list(&shell, cx, saved);
    assert_eq!(
        built.each_ref().map(|n| n.get()),
        [1, 1],
        "only the open thread"
    );

    // The other 99 are settled. The first of them is right under the heading.
    click(cx, "settled");
    click(cx, "thread-1");
    assert_eq!(built.each_ref().map(|n| n.get()), [2, 2]);
}

#[gpui::test]
fn a_saved_thread_ignores_new_model_lists_until_it_is_opened(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let saved = records(&shell, cx, 3, 1);
    list(&shell, cx, saved);
    let notices = Rc::new(Cell::new(0));
    let threads = shell.read_with(cx, |s, _| s.spaces[0].threads.clone());
    let mut heard = |i: usize| {
        let seen = notices.clone();
        let watching =
            cx.update(|_, cx| cx.observe(&threads[i], move |_, _| seen.set(seen.get() + 1)));
        cx.run_until_parked();
        notices.set(0);
        publish(cx);
        drop(watching);
        notices.get()
    };
    assert_eq!(heard(0), 1, "the open thread names its model");
    assert_eq!(heard(1), 0);
}

#[gpui::test]
fn only_an_open_thread_looks_for_its_repository(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let outside = tempfile::tempdir().unwrap();
    let mut saved = records(&shell, cx, 100, 0);
    for record in &mut saved {
        record.project = outside.path().into();
        record.draft = "Not sent yet".into();
    }
    let looks = count(Part::DiskLookup, || list(&shell, cx, saved));
    assert!((1..5).contains(&looks), "{looks} for 100 threads");
    let mut drawn = 0;
    let looks = count(Part::DiskLookup, || {
        drawn = count(Part::Window, || redraw(cx));
    });
    assert!(drawn > 0);
    assert_eq!(looks, 0, "drawing uses the stored answer");
}

#[gpui::test]
fn threads_that_load_off_screen_draw_nothing(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    add_project(cx);
    finish_slide(cx);
    let saved = records(&shell, cx, 20, 1);
    assert_eq!(count(Part::Window, || list(&shell, cx, saved)), 0);
    // They are old enough to settle while they load, which moves their rows.
    let settled = shell.read_with(cx, |s, cx| {
        let threads = s.spaces[0].threads.iter();
        threads.filter(|t| t.read(cx).summary().settled).count()
    });
    assert_eq!(settled, 19);
}

#[gpui::test]
fn a_new_model_list_redraws_only_where_models_are_named(cx: &mut TestAppContext) {
    let (_, cx) = open(cx);
    assert_eq!(count(Part::Sidebar, || publish(cx)), 0);
    click(cx, "settings");
    assert!(count(Part::Window, || publish(cx)) > 0);
}

#[gpui::test]
fn what_is_left_of_a_plan_redraws_only_where_it_shows(cx: &mut TestAppContext) {
    let (_, cx) = open(cx);
    let hear = |cx: &mut VisualTestContext, used| {
        cx.update(|_, cx| crate::usage::tests::hear(used, cx));
        cx.run_until_parked();
    };
    let sidebar = count(Part::Sidebar, || {
        assert!(count(Part::Window, || hear(cx, 80)) > 0);
        // Most replies say the same again.
        assert_eq!(count(Part::Window, || hear(cx, 80)), 0);
    });
    assert_eq!(sidebar, 0);
}

#[gpui::test]
fn a_streamed_reply_leaves_the_sidebar_alone(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let chat = shell.read_with(cx, |s, _| s.spaces[0].threads[0].clone());
    let feed = |cx: &mut VisualTestContext, events: Vec<Event>| {
        cx.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
        cx.run_until_parked();
    };
    let block: BlockId = serde_json::from_str("1").unwrap();
    let words = || Event::BlockDelta {
        block,
        text: "more words ".into(),
    };
    let kind = BlockKind::Text;
    let start = Event::BlockStarted { block, kind };
    feed(
        cx,
        vec![Event::Sent(Command::Prompt("Go".into())), start, words()],
    );
    let mut windows = 0;
    let sidebar = count(Part::Sidebar, || {
        windows = count(Part::Window, || {
            (0..10).for_each(|_| feed(cx, vec![words()]))
        });
    });
    assert!(windows > 0, "the reply grew on screen");
    assert_eq!(sidebar, 0);
}

#[gpui::test]
fn lists_build_the_rows_in_view_however_long_they_are(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let saved = records(&shell, cx, 60, 40);
    // All of them settle but the one on screen. The folded section holds the rest.
    list(&shell, cx, saved);
    click(cx, "settled");
    redraw(cx);
    let threads = count(Part::ThreadRow, || redraw(cx));
    let messages = count(Part::MessageRow, || redraw(cx));
    assert!((5..60).contains(&threads), "{threads} thread rows");
    assert!((5..60).contains(&messages), "{messages} message rows");

    let more = records(&shell, cx, 600, 1);
    list(&shell, cx, more);
    let mut long = records(&shell, cx, 1, 2_000);
    long[0].updated_ms = u64::MAX;
    list(&shell, cx, long);
    let reopened = count(Part::MessageRow, || click(cx, "thread-660"));
    let turns = shell.read_with(cx, |s, cx| {
        let space = &s.spaces[0];
        space.threads[space.selected].read(cx).turns().len()
    });
    assert_eq!(turns, 2_000);
    assert!(reopened < 60, "{reopened} rows to open a long thread");
    // The list may start and end inside a row, so one more can be in view.
    assert!(count(Part::ThreadRow, || redraw(cx)) <= threads + 1);
    assert!(count(Part::MessageRow, || redraw(cx)) <= messages + 1);
}

/// Every minute while checks run, for all threads.
#[gpui::test]
fn github_saying_the_same_again_draws_nothing(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let saved = records(&shell, cx, 3, 1);
    list(&shell, cx, saved);
    let say = |checks: Checks, cx: &mut VisualTestContext| {
        let pull = PullRequest {
            number: 7,
            stage: Stage::Open,
            checks,
            head: "abc".into(),
        };
        let threads = shell.read_with(cx, |s, cx| {
            let ids = s.spaces[0].threads.iter().map(|chat| chat.read(cx).id());
            ids.map(|id| s.engine.thread(id).unwrap())
                .collect::<Vec<_>>()
        });
        for thread in threads {
            let _ = thread.desk(Action::NotePull(Some(pull.clone())));
        }
        cx.run_until_parked();
    };
    let sidebar =
        |checks: Checks, cx: &mut VisualTestContext| count(Part::Sidebar, || say(checks, cx));
    assert!(sidebar(Checks::Running, cx) > 0);
    assert_eq!(sidebar(Checks::Running, cx), 0);
    assert!(sidebar(Checks::Passed, cx) > 0);
}

#[gpui::test]
fn the_inbox_reads_background_summaries_and_only_builds_visible_rows(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    add_project(cx);
    click(cx, "clear-project-filter");
    let built = Rc::new(Cell::new(0));
    let transcripts = built.clone();
    cx.update(|_, cx| {
        cx.observe_new::<Live>(move |_, _, _| transcripts.set(transcripts.get() + 1))
            .detach();
    });
    let mut saved = records(&shell, cx, 400, 1);
    let now = crate::history::millis(std::time::SystemTime::now());
    for (i, row) in saved.iter_mut().enumerate() {
        row.updated_ms = now - 1_000 * i as u64;
    }
    let drawn = count(Part::ThreadRow, || list(&shell, cx, saved));
    assert!((1..35).contains(&drawn), "{drawn} for 400 rows");
    assert_eq!(
        built.get(),
        0,
        "reading the inbox should not open any saved chat"
    );
    assert!(cx.debug_bounds("thread-title-0-0").is_some());
    assert!(cx.debug_bounds("thread-title-0-399").is_none());
    let looks = count(Part::DiskLookup, || redraw(cx));
    assert_eq!(looks, 0, "a cross-project redraw must not touch the disk");
    let visible = count(Part::ThreadRow, || redraw(cx));
    assert!((5..15).contains(&visible), "{visible} visible rows");
    click(cx, "thread-title-0-1");
    assert_eq!(built.get(), 1, "only the requested conversation opens");
}
