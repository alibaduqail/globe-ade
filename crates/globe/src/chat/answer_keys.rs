//! Allowing a request and stopping a reply from the keyboard. The shell hears
//! the keys and asks the focused chat.

use super::{Chat, requests::Verdict};
use globe_core::session::RequestId;
use gpui::{prelude::*, *};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

/// A request takes the allow key only this long after it came into view, because
/// a press any sooner may have been meant for something else.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct AnswerKeys {
    /// The request card as last drawn. `None` when the chat drew none.
    card: Option<Card>,
    /// When a request last left the screen.
    pub request_left: Option<Instant>,
    /// The composer must not send for the latest press of the allow key.
    pub press_taken: bool,
}

struct Card {
    request: RequestId,
    scroll: ScrollHandle,
    /// Since when all of the card has been in view. Painting writes it.
    in_view: Rc<Cell<Option<Instant>>>,
}

pub(super) fn scroll_key(request: &RequestId) -> SharedString {
    format!("request-scroll-{}", request.as_str()).into()
}

impl Chat {
    /// Call before drawing, so that a request that isn't drawn can't be allowed.
    pub(super) fn forget_card(&mut self) {
        self.keys.card = None;
    }

    /// Records what of the request is in view as `card` is painted.
    pub(super) fn watch_card(
        &mut self,
        card: Stateful<Div>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Some(request) = self.thread.request_id() else {
            return card;
        };
        // Kept only while every frame draws this card, so it starts over when
        // the card comes back or another request takes its place.
        let key = SharedString::from(format!("request-in-view-{}", request.as_str()));
        let in_view =
            window.use_keyed_state(key, cx, |_, _| Rc::<Cell<Option<Instant>>>::default());
        let in_view = in_view.read(cx).clone();
        let scroll = crate::readable::scroll_handle(scroll_key(&request), window, cx);
        self.keys.card = Some(Card {
            request,
            scroll,
            in_view: in_view.clone(),
        });
        let watch = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let seen = bounds.intersect(&window.content_mask().bounds).size;
                let all = seen.width + px(1.) >= bounds.size.width
                    && seen.height + px(1.) >= bounds.size.height;
                let now = cx.background_executor().now();
                in_view.set(all.then(|| in_view.get().unwrap_or(now)));
            },
        );
        card.relative().child(watch.absolute().inset_0())
    }

    /// Whether a text field other than the composer has the keyboard, so that
    /// the allow key may mean something else there.
    fn in_another_field(&self, window: &Window, cx: &App) -> bool {
        let composer = self.draft_field();
        let composing = composer.is_some_and(|d| d.focus_handle(cx).is_focused(window));
        !composing && window.context_stack().iter().any(|c| c.contains("Input"))
    }

    /// A press of the allow key, `held` if the key never came up. Returns
    /// whether the press is the request's, so that nothing else acts on it.
    pub(crate) fn allow_key(
        &mut self,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tools.terminal_focused(window, cx) || self.in_another_field(window, cx) {
            self.keys.press_taken = false;
            return false;
        }
        let now = cx.background_executor().now();
        // A second press, soon after the first answered, is no follow-up to queue.
        let left = self.keys.request_left;
        let waiting = self.thread.request_id().is_some() || left.is_some_and(|t| now - t < SETTLE);
        if waiting && !held {
            self.allow_drawn(now, window, cx);
        }
        self.keys.press_taken = waiting || held;
        self.keys.press_taken
    }

    fn allow_drawn(&mut self, now: Instant, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            return;
        }
        let Some(card) = &self.keys.card else { return };
        if card.in_view.get().is_none_or(|since| now - since < SETTLE) {
            return;
        }
        if crate::readable::more_below(&card.scroll) {
            // Less than a screen, so that no line goes by unseen.
            let shown = card.scroll.bounds().size.height;
            let step = (shown - px(24.)).max(shown / 2.);
            let offset = card.scroll.offset();
            let end = -card.scroll.max_offset().y;
            card.scroll
                .set_offset(point(offset.x, (offset.y - step).max(end)));
            card.in_view.set(Some(now));
            cx.notify();
            return;
        }
        let request = card.request.clone();
        self.answer(&request, Verdict::Once, window, cx);
    }

    /// Does what the round button does while it shows Stop. Returns whether
    /// there was a reply to stop.
    pub(crate) fn stop_key(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tools.terminal_focused(window, cx) || self.picker.is_some() || !self.thread.busy() {
            return false;
        }
        self.stop(cx);
        true
    }
}
