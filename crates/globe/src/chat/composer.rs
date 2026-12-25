//! The row under the draft: the model and effort on the left, and one round button on the right.
use super::{Chat, requests::Verdict};
use crate::{
    motion::reduce_motion,
    press::{Fixed, Press, Serial},
    ui::{self, ACCENT, ON_ACCENT, Tip},
};
use globe_core::session::{Status, Turn, TurnState};
use globe_engine::thread::Thread;
use gpui::{prelude::*, *};
use std::{sync::Arc, time::Duration};

const ARROW: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M8 13V3M3.8 7.2L8 3l4.2 4.2" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const PICTURE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="black" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><rect x="1.8" y="2.8" width="12.4" height="10.4" rx="2.2"/><circle cx="5.4" cy="6.2" r="1.1"/><path d="M2.2 11.6l3.3-2.9 2.3 1.9 2.9-3.1 3.2 3.2"/></g></svg>"##;
/// A dot on the edge of an otherwise empty square, so that turning the square moves it in a circle.
const MOON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="46" height="46" viewBox="0 0 46 46"><circle cx="36.8" cy="9.2" r="3" fill="black"/></svg>"##;
const ORBIT: Duration = Duration::from_millis(2600);

/// `name` is what the button does, for its tooltip and for screen readers.
fn round(id: &'static str, name: &'static str, size: Rems) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(name)
        .tooltip(Tip::view(name))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .size(size)
        .flex_shrink_0()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
}

impl Chat {
    pub(super) fn composer_row(&self, cx: &mut Context<Self>) -> Div {
        let busy = self.thread.busy();
        let typed = !self.draft_message(cx).is_blank();
        let (id, name) = if self.replying_to(cx).is_some() {
            ("reply", self.decline_name())
        } else if typed && self.thread.can_queue() {
            ("queue", "Queue")
        } else {
            ("send", "Send")
        };
        let beside = id != "send";
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                self.selector(cx)
                    .flex_1()
                    .w(px(0.))
                    .h(ui::pt(30.))
                    .ml(px(-5.)),
            )
            .child(
                ui::button("add-pictures", "Add pictures or files")
                    .icon(PICTURE)
                    .quiet()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.choose_pictures(w, cx))),
            )
            .when(busy, |row| row.child(self.stop_button(beside, cx)))
            .when(!busy || beside, |row| {
                row.child(self.send_button(id, name, typed, cx))
            })
    }

    fn send_button(
        &self,
        id: &'static str,
        name: &'static str,
        typed: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        round(id, name, ui::pt(32.))
            .bg(ACCENT)
            .when(!typed, |button| button.opacity(0.35))
            .when(typed, |button| {
                button.cursor_pointer().hover(|button| button.opacity(0.85))
            })
            .child(svg().data(ARROW).size(ui::pt(15.)).text_color(ON_ACCENT))
            .acts_on(id)
            .on_click(cx.listener(|this, id, w, cx| match *id {
                "reply" => {
                    if let Some(request) = this.replying_to(cx) {
                        this.answer(&request, Verdict::Deny, w, cx)
                    }
                }
                "queue" => this.enqueue(w, cx),
                _ => this.submit(w, cx),
            }))
    }

    /// Stop acts on one reply. This count stays the same from the moment its
    /// prompt is sent until it ends, and the next reply has another.
    pub(super) fn finished_turns(&self) -> Serial {
        Serial(self.thread.read(finished))
    }

    /// `small` leaves room for the button that queues a draft or sends a reply.
    fn stop_button(&self, small: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let accent = Rgba::from(ACCENT);
        let waiting = self
            .thread
            .read(|thread| thread.record().session.status() == Status::WaitingOnUser);
        let stopping = self.thread.stopping();
        let moving = !stopping && !waiting && !reduce_motion(cx);
        let square = ui::pt(if small { 8. } else { 10. });
        let name = if stopping { "Stopping" } else { "Stop" };
        round("stop", name, ui::pt(if small { 26. } else { 32. }))
            .bg(ui::HOVER)
            .when(!small && !stopping, |button| {
                let moon = svg()
                    .data(MOON)
                    .absolute()
                    .size(ui::pt(46.))
                    .text_color(accent);
                button.child(
                    div()
                        .absolute()
                        .left(ui::pt(-4.))
                        .top(ui::pt(-4.))
                        .size(ui::pt(40.))
                        .rounded_full()
                        .border_1()
                        .border_color(accent.opacity(0.27))
                        .child(
                            div()
                                .absolute()
                                .left(ui::pt(-4.))
                                .top(ui::pt(-4.))
                                .size(ui::pt(46.))
                                .child(if moving {
                                    moon.with_timed_transformation(
                                        TimedTransformation::rotation(ORBIT, Default::default())
                                            .with_max_fps(30.),
                                    )
                                } else {
                                    moon
                                }),
                        ),
                )
            })
            .child(
                div()
                    .size(square)
                    .rounded(px(2.5))
                    .bg(ui::STRONG)
                    .when(stopping, |square| square.opacity(0.4)),
            )
            .when(!stopping, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(ui::SELECTED))
                    .acts_on(self.finished_turns())
                    .on_click(cx.listener(|this, &Serial(turn), _, cx| {
                        // The engine may have gone on to the next reply by now.
                        if this.finished_turns().0 == turn {
                            this.stop(cx);
                        }
                    }))
            })
    }
}

fn finished(thread: &Thread) -> usize {
    let turns = thread.record().session.turns().iter();
    let ended = |turn: &&Arc<Turn>| matches!(turn.state, TurnState::Finished(_));
    turns.filter(ended).count()
}
