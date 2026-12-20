use super::{Block, Transcript};
use crate::example;
use gpui::{
    Entity, Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext,
    point, px, size,
};
use std::time::Duration;

fn open(cx: &mut TestAppContext) -> (Entity<Transcript>, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let t = Transcript::new(example::conversation(), cx);
        t.focus(window, cx);
        t
    });
    cx.simulate_resize(size(px(960.), px(600.)));
    cx.run_until_parked();
    (view, cx)
}

fn scroll(cx: &mut VisualTestContext, dy: f32) {
    let position = cx.debug_bounds("transcript").unwrap().center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        ..Default::default()
    });
}

fn advance(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.update(|w, cx| w.simulate_next_frame(cx));
    cx.run_until_parked();
}

#[gpui::test]
fn wheel_moves_the_document_once_and_the_springs_settle(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    for _ in 0..6 {
        scroll(cx, -24.);
    }
    view.read_with(cx, |t, _| {
        assert_eq!(t.offset, 144.);
        assert!(t.visible.len() < t.blocks.len());
        assert!(t.visible.iter().any(|(i, _)| t.flow.shift(*i) > 0.));
    });
    for _ in 0..65 {
        advance(cx);
    }
    view.read_with(cx, |t, _| {
        assert_eq!(t.offset, 144.);
        assert!(t.visible.iter().all(|(i, _)| t.flow.shift(*i) == 0.));
    });
    scroll(cx, 500.);
    assert_eq!(view.read_with(cx, |t, _| t.offset), 0.);
}

#[gpui::test]
fn dragging_the_map_tracks_the_pointer_and_clamps_at_both_ends(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let rail = cx.debug_bounds("map").unwrap();
    let top = point(rail.center().x, rail.top() + px(25.));
    let end = point(rail.center().x, rail.bottom() - px(5.));
    cx.simulate_mouse_down(top, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    view.read_with(cx, |t, _| {
        assert_eq!(t.offset, t.limit());
        assert_eq!(t.current, 5);
        assert!(t.visible.iter().all(|(i, _)| t.flow.shift(*i) == 0.));
    });
    cx.simulate_mouse_move(top, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(top, MouseButton::Left, Modifiers::default());
    assert_eq!(view.read_with(cx, |t, _| t.offset), 0.);
}

#[gpui::test]
fn keyboard_scroll_and_reduce_motion(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    scroll(cx, -90.);
    view.read_with(cx, |t, _| {
        assert_eq!(t.offset, 90.);
        assert!(t.visible.iter().all(|(i, _)| t.flow.shift(*i) == 0.));
    });
    cx.simulate_keystrokes("end");
    view.read_with(cx, |t, _| assert_eq!(t.offset, t.limit()));
    cx.simulate_keystrokes("home pagedown");
    assert_eq!(view.read_with(cx, |t, _| t.offset), 540.);
}

#[gpui::test]
fn narrower_view_remeasures_and_keeps_the_reading_position(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    scroll(cx, -700.);
    let (total, index) = view.read_with(cx, |t, _| (t.total, t.visible[0].0));
    cx.simulate_resize(size(px(448.), px(600.)));
    cx.run_until_parked();
    view.read_with(cx, |t, _| {
        assert!(t.total > total);
        assert_eq!(index, t.visible[0].0);
        assert!(t.visible.iter().all(|(i, _)| t.flow.shift(*i) == 0.));
    });
}

#[gpui::test]
fn selection_copies_original_text_across_rows(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        Transcript::new(
            vec![Block::text("An example"), Block::text("Some more text")],
            cx,
        )
    });
    cx.run_until_parked();
    let (from, to) = view.read_with(cx, |t, _| {
        let a = t.visible[0].1.bounds();
        let b = t.visible[1].1.bounds();
        (
            point(a.left(), a.center().y),
            point(b.right() - px(1.), b.center().y),
        )
    });
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("An example\n\nSome more text")
    );
}

#[gpui::test]
fn new_input_interrupts_an_animated_prompt_jump(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|w, cx| view.update(cx, |t, cx| t.jump(4, w, cx)));
    for _ in 0..6 {
        advance(cx);
    }
    let mid = view.read_with(cx, |t, _| {
        assert!(t.offset > 0. && t.offset < t.bands[t.prompts[4]].top - 36.);
        t.offset
    });
    scroll(cx, 20.);
    for _ in 0..60 {
        advance(cx);
    }
    view.read_with(cx, |t, _| assert_eq!(t.offset, mid - 20.));
}

#[gpui::test]
fn hovering_the_map_reveals_a_prompt_without_scrolling(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let rail = cx.debug_bounds("map").unwrap();
    cx.simulate_mouse_move(rail.center(), None, Modifiers::default());
    assert!(cx.debug_bounds("map-hint").is_some());
    assert_eq!(view.read_with(cx, |t, _| t.offset), 0.);
    let content = cx.debug_bounds("transcript").unwrap();
    cx.simulate_mouse_move(content.center(), None, Modifiers::default());
    assert!(cx.debug_bounds("map-hint").is_none());
}
