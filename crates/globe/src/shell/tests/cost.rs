//! What a change may cost. These tests count work instead of timing it, so a
//! busy machine can't fail them and a slow change can't pass them.
use super::{click, setup};
use crate::{history::Record, live::Live, shell::Shell};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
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
    cx.update(|window, cx| shell.update(cx, |s, cx| s.list_threads(0, Ok(records), window, cx)));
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
