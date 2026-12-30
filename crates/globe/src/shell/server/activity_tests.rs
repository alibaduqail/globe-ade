use super::fixture::{Fixture, detail, listing};
use crate::chat::activity::{Announcements, Preferences, ToolCalls};
use crate::shell::activity::tests::spoken;
use gpui::{TestAppContext, VisualTestContext, px, size};
use std::sync::Arc;
use t3_client::{Activity, ActivityKind, Event, Message, MessageItem, MessagePhase};

fn set(w: &mut VisualTestContext, calls: ToolCalls) {
    w.update(|_, cx| {
        cx.set_global(Preferences {
            calls,
            announcements: Announcements::Everything,
            window_title: true,
            ..Default::default()
        });
        cx.refresh_windows();
    });
    w.run_until_parked();
}

fn message(ordinal: u64, role: &str, text: &str) -> Arc<Message> {
    Arc::new(Message {
        id: format!("m{ordinal}"),
        thread_id: "thread".into(),
        run_id: Some("run".into()),
        item: MessageItem {
            ordinal: Some(ordinal),
            ..Default::default()
        },
        role: role.into(),
        text: text.into(),
        streaming: false,
        attachments: vec![],
    })
}

fn work(ordinal: u64, status: &str) -> Arc<Activity> {
    Arc::new(Activity {
        id: format!("w{ordinal}"),
        thread_id: "thread".into(),
        run_id: Some("run".into()),
        ordinal: Some(ordinal),
        kind: ActivityKind::Tool,
        status: status.into(),
        label: "Inspect checkout".into(),
        detail: "ls src\n\nlib.rs".into(),
    })
}

#[gpui::test]
fn zen_keeps_a_completed_answer_before_a_steer_but_not_commentary(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false);
    f.w.simulate_resize(size(px(1220.), px(980.)));
    set(f.w, ToolCalls::Zen);
    let mut listing = listing("main");
    Arc::make_mut(&mut listing.threads[0]).active_run_id = Some("run".into());
    f.event(Event::Shell(listing.clone()));
    let mut thread = detail();
    thread.messages = vec![
        message(0, "user", "One"),
        message(1, "assistant", "First answer"),
        message(2, "assistant", "Commentary"),
        message(3, "user", "Two"),
        message(4, "assistant", "Second answer"),
        message(5, "assistant", "Background notification"),
    ];
    Arc::make_mut(&mut thread.messages[1]).item.phase = MessagePhase::Final;
    Arc::make_mut(&mut thread.messages[2]).item.phase = MessagePhase::Interim;
    Arc::make_mut(&mut thread.messages[3]).item.steer = true;
    Arc::make_mut(&mut thread.messages[5]).item.phase = MessagePhase::Async;
    f.event(Event::Thread(thread));
    f.click("copy-connected-1");
    assert_eq!(
        f.w.read_from_clipboard().unwrap().text().as_deref(),
        Some("First answer")
    );
    f.click("copy-connected-2");
    assert_eq!(
        f.w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Two")
    );
    assert!(f.w.debug_bounds("copy-connected-3").is_none());
    Arc::make_mut(&mut listing.threads[0]).active_run_id = None;
    f.event(Event::Shell(listing));
    f.click("copy-connected-3");
    assert_eq!(
        f.w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Second answer")
    );
}

#[gpui::test]
fn connected_visibility_tracks_settings_find_and_the_end_of_a_run(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false);
    f.w.simulate_resize(size(px(1230.), px(990.)));
    f.w.simulate_accessibility_activation();
    set(f.w, ToolCalls::Zen);
    let mut listing = listing("main");
    Arc::make_mut(&mut listing.threads[0]).active_run_id = Some("run".into());
    f.event(Event::Shell(listing.clone()));
    let mut thread = detail();
    thread.messages = vec![
        message(0, "user", "Read the repo"),
        message(1, "assistant", "Checking the folder"),
    ];
    thread.activity = vec![work(2, "running")];
    f.event(Event::Thread(thread.clone()));
    f.assert_visible("connected-prompt");
    f.assert_visible("connected-thinking");
    let words = spoken(f.w);
    assert!(
        words.contains("Checking the folder") && words.contains("Inspect checkout"),
        "{words}"
    );
    assert!(f.w.debug_bounds("connected-answer").is_none());
    assert!(f.w.debug_bounds("connected-call").is_none());
    assert_eq!(
        f.w.window_title().as_deref(),
        Some("Working · Thread · Project · Globe ADE")
    );
    f.click("remote-find-chat");
    f.w.simulate_input("Checking");
    f.w.run_until_parked();
    f.assert_visible("connected-answer");
    let tree =
        f.w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    assert!(tree.contains("1 of 1"));
    f.w.simulate_keystrokes("escape");
    f.w.run_until_parked();
    assert!(f.w.debug_bounds("connected-answer").is_none());
    set(f.w, ToolCalls::HideSuccessful);
    f.assert_visible("connected-answer");
    f.assert_visible("connected-call");
    thread.activity[0] = work(2, "completed");
    f.event(Event::Thread(thread.clone()));
    assert!(f.w.debug_bounds("connected-call").is_none());
    thread.activity.push(work(3, "failed"));
    f.event(Event::Thread(thread.clone()));
    f.assert_visible("connected-call");
    set(f.w, ToolCalls::ShowAll);
    f.assert_visible("connected-steps");
    f.click("connected-steps");
    f.click("connected-call");
    f.assert_visible("connected-output");
    set(f.w, ToolCalls::Zen);
    f.assert_visible("connected-error");
    thread
        .messages
        .push(message(4, "assistant", "The repo contains a library."));
    f.event(Event::Thread(thread));
    assert!(f.w.debug_bounds("connected-answer").is_none());
    Arc::make_mut(&mut listing.threads[0]).active_run_id = None;
    f.event(Event::Shell(listing));
    f.assert_visible("connected-answer");
    assert!(f.w.debug_bounds("connected-thinking").is_none());
    assert_eq!(spoken(f.w), "Done");
    assert_eq!(
        f.w.window_title().as_deref(),
        Some("Thread · Project · Globe ADE")
    );
}

#[gpui::test]
fn forked_work_with_the_same_item_id_copies_the_selected_source(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false);
    let mut thread = detail();
    let mut parent = work(1, "completed");
    let entry = Arc::make_mut(&mut parent);
    entry.thread_id = "parent".into();
    entry.detail = "Earlier checkout".into();
    thread.activity = vec![parent, work(1, "completed")];
    f.event(Event::Thread(thread));
    f.click("remote-activity");
    for (row, expected) in [
        ("work-record-0", "ls src\n\nlib.rs"),
        ("work-record-1", "Earlier checkout"),
    ] {
        f.click(row);
        f.click("remote-copy-output");
        assert_eq!(
            f.w.read_from_clipboard().unwrap().text().as_deref(),
            Some(expected)
        );
    }
}
