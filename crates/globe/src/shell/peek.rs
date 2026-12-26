//! A hidden sidebar slides over the page while the pointer is at the left edge.
use super::{CARD_INSET, SIDEBAR_TOP, Shell, SlideFrame};
use crate::motion::reduce_motion;
use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

const SLIDE: Duration = Duration::from_millis(180);
/// How long the pointer may stray before the sidebar leaves.
const GRACE: Duration = Duration::from_millis(250);
/// The pointer may go this far past the edge of the sidebar.
const SLACK: Pixels = px(16.);

pub(super) struct Peek {
    open: bool,
    /// How much of the sidebar was out when it last changed direction.
    from: f32,
    since: Instant,
    leaving: Option<Task<()>>,
}

impl Peek {
    fn shown(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.since).as_secs_f32();
        let left = 1. - (elapsed / SLIDE.as_secs_f32()).min(1.);
        let target = if self.open { 1. } else { 0. };
        target + (self.from - target) * left.powi(3)
    }

    fn moving(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) < SLIDE
    }
}

impl Shell {
    fn set_peek(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.peek.as_ref().map_or(!open, |peek| peek.open == open) {
            return;
        }
        let now = cx.background_executor().now();
        let mut from = self.peek.as_ref().map_or(0., |peek| peek.shown(now));
        if reduce_motion(cx) {
            from = if open { 1. } else { 0. };
        }
        // Leaving runs inside the task that `leaving` holds, so keep it.
        let leaving = self.peek.take().and_then(|peek| peek.leaving);
        self.peek = Some(Peek {
            open,
            from,
            since: now,
            leaving: leaving.filter(|_| !open),
        });
        cx.notify();
    }

    /// Something the user is in the middle of keeps the sidebar out.
    fn holds_peek(&self, cx: &App) -> bool {
        self.finder.is_some() || self.thread_menu.is_some() || cx.has_active_drag()
    }

    fn track_peek(&mut self, inside: bool, cx: &mut Context<Self>) {
        let Some(peek) = &mut self.peek else { return };
        if inside {
            peek.leaving = None;
            self.set_peek(true, cx);
        } else if peek.open && peek.leaving.is_none() {
            peek.leaving = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(GRACE).await;
                    let gone = this.update(cx, |shell, cx| {
                        let gone = !shell.holds_peek(cx);
                        if gone {
                            shell.set_peek(false, cx);
                        }
                        gone
                    });
                    if gone.unwrap_or(true) {
                        break;
                    }
                }
            }));
        }
    }

    /// Whether a point is over the sidebar while it peeks out.
    pub(super) fn over_peek(&self, x: Pixels, window: &Window) -> bool {
        self.peek.is_some() && x < self.sidebar_size(window).width
    }

    /// The edge that brings the sidebar out, and the sidebar once it is out.
    pub(super) fn peek_view(
        &mut self,
        sidebar: Size<Pixels>,
        frame: &SlideFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let now = cx.background_executor().now();
        let moving = self.peek.as_ref().is_some_and(|peek| peek.moving(now));
        if moving && !reduce_motion(cx) {
            window.request_animation_frame();
        } else if self.peek.as_ref().is_some_and(|peek| !peek.open) {
            self.peek = None;
        }
        let layer = div().absolute().inset_0();
        let Some(shown) = self.peek.as_ref().map(|peek| peek.shown(now)) else {
            return layer.child(
                div()
                    .id("peek-edge")
                    .debug_selector(|| "peek-edge".into())
                    .absolute()
                    .left_0()
                    .top(SIDEBAR_TOP)
                    .bottom_0()
                    .w(CARD_INSET)
                    .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                        if *inside && !cx.has_active_drag() {
                            this.set_peek(true, cx);
                        }
                    })),
            );
        };
        let moved = cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            this.track_peek(event.position.x < sidebar.width + SLACK, cx);
        });
        let left = cx.listener(|this, _: &MouseExitEvent, _, cx| this.track_peek(false, cx));
        let viewport = super::content_size(window);
        layer.child(
            div()
                .debug_selector(|| "peek".into())
                .occlude()
                .absolute()
                .top_0()
                .left(sidebar.width * (shown - 1.))
                .w(sidebar.width)
                .h_full()
                .overflow_hidden()
                .bg(rgb(0x211f2b))
                .border_r_1()
                .border_color(rgba(0xffffff1f))
                .shadow_lg()
                // The window's own gradient, so that the colors don't change
                // when the sidebar is shown for good.
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(viewport.width)
                        .h(viewport.height)
                        .child(frame.palette.backdrop(&self.grain, Some(sidebar.width))),
                )
                .child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, w, cx| {
                                if phase == DispatchPhase::Capture {
                                    moved(event, w, cx);
                                }
                            });
                            window.on_mouse_event(move |event: &MouseExitEvent, phase, w, cx| {
                                if phase == DispatchPhase::Capture {
                                    left(event, w, cx);
                                }
                            });
                        },
                    )
                    .absolute()
                    .size_full(),
                )
                .child(self.sidebar_rail(sidebar, frame, window, cx)),
        )
    }
}
