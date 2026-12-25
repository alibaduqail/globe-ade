use crate::{chat::Chat, history::Record, shell::Shell};
use globe_core::session::{BlockContent, BlockId, BlockKind, Command, Event, Outcome};
use gpui::{
    Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use std::{cell::Cell, rc::Rc};

fn setup(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    let (root, cx) = cx.add_window_view(crate::root);
    cx.simulate_resize(size(px(1200.), px(800.)));
    let shell = root.read_with(cx, |root, _| {
        root.view().clone().downcast::<Shell>().unwrap()
    });
    (shell, cx)
}

/// Puts threads named after `titles` at the front of the open space.
fn add_threads(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    titles: impl Iterator<Item = String>,
) -> Vec<Entity<Chat>> {
    let chats = cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let root = s.spaces[0].project.root.clone();
            let chats: Vec<_> = titles
                .map(|title| {
                    let mut record = Record::new(root.clone());
                    record.title = title;
                    let environment = s.spaces[0].environment.clone();
                    let graph = s.spaces[0].graph.clone();
                    let project = &s.spaces[0].project;
                    s.chat(record, project, environment, graph, window, cx)
                })
                .collect();
            s.spaces[0].threads.splice(0..0, chats.clone());
            cx.notify();
            chats
        })
    });
    cx.run_until_parked();
    chats
}

/// Counts how often `view` said that it changed. That is not how often it was
/// drawn: a change inside it also draws it. For that, use [`crate::work`].
fn changes<T: 'static>(view: &Entity<T>, cx: &mut VisualTestContext) -> Rc<Cell<usize>> {
    let count = Rc::new(Cell::new(0));
    let seen = count.clone();
    cx.update(|_, cx| {
        cx.observe(view, move |_, _| seen.set(seen.get() + 1))
            .detach()
    });
    count
}

fn feed(chat: &Entity<Chat>, cx: &mut VisualTestContext, events: Vec<Event>) {
    cx.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    cx.run_until_parked();
}

fn block() -> BlockId {
    serde_json::from_str("1").unwrap()
}

fn delta(text: &str) -> Event {
    Event::BlockDelta {
        block: block(),
        text: text.into(),
    }
}

fn begin(chat: &Entity<Chat>, cx: &mut VisualTestContext) {
    let start = Event::BlockStarted {
        block: block(),
        kind: BlockKind::Text,
    };
    feed(
        chat,
        cx,
        vec![
            Event::Sent(Command::Prompt("Go".into())),
            start,
            delta("One "),
        ],
    );
}

#[gpui::test]
fn the_sidebar_redraws_when_a_thread_changes_but_not_for_streamed_text(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let chats = add_threads(
        &shell,
        cx,
        ["Shown", "Hidden"].map(String::from).into_iter(),
    );
    let column = shell.read_with(cx, |s, _| s.spaces[0].column.clone());
    let switcher = shell.read_with(cx, |s, _| s.switcher.clone());
    let (column, switcher) = (changes(&column, cx), changes(&switcher, cx));
    for chat in &chats {
        let before = column.get();
        begin(chat, cx);
        assert!(column.get() > before, "Draft became Running");
        assert_eq!(column.get(), switcher.get());

        let before = column.get();
        for _ in 0..20 {
            feed(chat, cx, vec![delta("more "), delta("words ")]);
        }
        assert_eq!(column.get(), before, "streamed text isn't in the sidebar");

        feed(
            chat,
            cx,
            vec![Event::TurnFinished {
                outcome: Outcome::Completed,
            }],
        );
        assert!(column.get() > before, "Running became Done");
        assert_eq!(column.get(), switcher.get());
    }
    // This error arrives without a `Changed` event.
    let before = column.get();
    cx.update(|window, cx| {
        chats[0].update(cx, |chat, cx| chat.fail_validation(window, cx));
    });
    cx.run_until_parked();
    assert_eq!(
        chats[0].read_with(cx, |chat, _| chat.summary().state.label()),
        "Error"
    );
    assert!(column.get() > before, "Done became Error");
}

#[gpui::test]
fn a_streamed_reply_is_complete_wherever_the_thread_is_shown(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let chats = add_threads(&shell, cx, ["A", "B"].map(String::from).into_iter());
    let select = |i: usize, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let id = s.spaces[0].threads[i].entity_id();
                s.select_thread(id, window, cx);
            })
        });
        cx.run_until_parked();
    };
    let check = |chat: &Entity<Chat>, cx: &mut VisualTestContext| {
        let (sent, drawn) = chat.read_with(cx, |chat, cx| chat.reply_and_drawn_tail(cx));
        let drawn = drawn.expect("the end of the reply is in view");
        assert!(!drawn.is_empty() && sent.ends_with(&drawn), "{drawn:?}");
    };
    select(0, cx);
    begin(&chats[0], cx);
    check(&chats[0], cx);
    let syncs = changes(&chats[0], cx);
    for _ in 0..5 {
        feed(&chats[0], cx, vec![delta("more words ")]);
        check(&chats[0], cx);
    }
    assert_eq!(syncs.get(), 0, "the row took the text by itself");
    // Long enough to start new rows several times.
    for i in 0..60 {
        feed(
            &chats[0],
            cx,
            vec![delta(&format!("Line {i}\n\n").repeat(9))],
        );
        check(&chats[0], cx);
    }
    // Text that arrives while another thread is on screen.
    select(1, cx);
    for _ in 0..3 {
        feed(&chats[0], cx, vec![delta("unseen ")]);
    }
    select(0, cx);
    check(&chats[0], cx);
    feed(
        &chats[0],
        cx,
        vec![Event::BlockCompleted {
            block: block(),
            content: BlockContent::Text("Corrected".into()),
            aborted: false,
        }],
    );
    check(&chats[0], cx);
    assert_eq!(
        chats[0].read_with(cx, |chat, cx| chat.reply_and_drawn_tail(cx).1),
        Some("Corrected".into())
    );
}

#[gpui::test]
fn a_scrolled_thread_list_opens_the_row_under_the_pointer(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let chats = add_threads(&shell, cx, (0..200).map(|i| format!("Thread {i}")));
    let selected = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let space = &s.spaces[0];
            space.threads[space.selected].clone()
        })
    };
    // The title bar, the space and "New thread" take 128 px above the list.
    let first = point(px(100.), px(128. + 24.));
    let row = px(52.);
    cx.simulate_click(first + point(px(0.), row * 2.), Modifiers::default());
    assert_eq!(selected(cx), chats[2]);
    for (scroll, index) in [(-100., 102), (-60., 162), (30., 132)] {
        cx.simulate_event(ScrollEvent {
            position: first,
            delta: ScrollDelta::Pixels(point(px(0.), row * scroll)),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.simulate_click(first + point(px(0.), row * 2.), Modifiers::default());
        assert_eq!(selected(cx), chats[index]);
    }
}

#[gpui::test]
fn a_screen_reader_still_finds_the_sidebar_when_only_the_draft_changes(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let chats = add_threads(&shell, cx, ["A"].map(String::from).into_iter());
    cx.simulate_accessibility_activation();
    for _ in 0..3 {
        cx.update(|_, cx| chats[0].update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        let tree = cx.update(|window, _| window.debug_a11y_tree_json().unwrap());
        for label in [
            "switch space",
            "New thread",
            "Project graph",
            "Message agent",
        ] {
            assert!(tree.contains(label), "{label}");
        }
    }
}

#[gpui::test]
fn a_button_that_appeared_under_the_pointer_redraws_when_the_pointer_leaves(
    cx: &mut TestAppContext,
) {
    let (shell, cx) = setup(cx);
    let chat = add_threads(&shell, cx, ["A"].map(String::from).into_iter()).remove(0);
    let row = cx.debug_bounds("thread-0").unwrap().center();
    cx.simulate_click(row, Modifiers::default());
    // Renaming puts Save where the terminal's icon was, and no button sees the
    // pointer enter.
    let button = cx.debug_bounds("terminal").unwrap().center();
    for name in ["thread-name", "rename"] {
        let place = cx.debug_bounds(name).unwrap().center();
        cx.simulate_click(place, Modifiers::default());
        cx.run_until_parked();
    }
    cx.simulate_event(ScrollEvent {
        position: button,
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("rename-save").unwrap().contains(&button));
    let frames = changes(&chat, cx);
    cx.simulate_mouse_move(point(px(20.), px(790.)), None, Modifiers::default());
    cx.run_until_parked();
    assert!(frames.get() > 0);
}

#[gpui::test]
fn rows_below_a_thread_group_start_where_it_ends(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let chats = add_threads(&shell, cx, ["A", "B", "C"].map(String::from).into_iter());
    shell.update(cx, |s, cx| {
        let [a, b, _] = [0, 1, 2].map(|i| chats[i].read(cx).id().to_owned());
        assert!(s.spaces[0].project.groups.join(&a, &b));
        cx.notify();
    });
    cx.run_until_parked();
    let group = cx.debug_bounds("thread-group").unwrap();
    let member = cx.debug_bounds("thread-1").unwrap();
    let below = cx.debug_bounds("thread-2").unwrap();
    assert!(member.bottom() < group.bottom());
    assert_eq!(below.top(), group.bottom() + px(3.));
    assert_eq!(below.left(), group.left());
    assert_eq!(below.right(), group.right());
}

#[gpui::test]
fn a_named_draft_shows_in_the_sidebar_after_an_error(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let chat = add_threads(&shell, cx, ["Plan"].map(String::from).into_iter()).remove(0);
    let row = cx.debug_bounds("thread-0").unwrap().center();
    cx.simulate_click(row, Modifiers::default());
    cx.update(|window, cx| chat.update(cx, |chat, cx| chat.fail_validation(window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("draft-line-0").is_none());
    cx.simulate_input(" again");
    assert_eq!(
        chat.read_with(cx, |chat, _| chat.summary().state.label()),
        "Error"
    );
    assert!(cx.debug_bounds("draft-line-0").is_some());
}
