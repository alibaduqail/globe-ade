//! Allowing a request and stopping a reply from the keyboard. The shell hears
//! the keys and asks the focused chat.

use super::{Chat, request_card::Read, requests::Verdict};
use globe_core::session::RequestId;
use gpui::{prelude::*, *};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

/// A request takes an answer only this long after it came into view, whether it
/// comes from a key, the mouse or a screen reader. A press any sooner was meant
/// for something else, such as the second half of a double click on the request
/// before it.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct AnswerKeys {
    /// The request card as last drawn. `None` when the chat drew none.
    card: Option<Drawn>,
    /// When a request last left the screen.
    pub request_left: Option<Instant>,
    /// The composer must not send for the latest press of the allow key.
    pub press_taken: bool,
    /// The request that was on the card when the first of these clicks began. A
    /// double click counts as one press, however slow the system lets it be.
    clicked: Option<(RequestId, usize)>,
    /// The next answer comes from the mouse, and not from a key.
    mouse: bool,
}

struct Drawn {
    request: RequestId,
    /// Since when all of the card has been in view. Painting writes it.
    in_view: Rc<Cell<Option<Instant>>>,
}

impl Chat {
    /// Call before drawing, so that a request that isn't drawn can't be answered.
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
        let Some((request, complete, read)) = self
            .card
            .as_ref()
            .map(|card| (card.request.id.clone(), card.complete(), card.read.clone()))
        else {
            return card;
        };
        // Kept only while every frame draws this card, so it starts over when
        // the card comes back, says more, or gives its place to another request.
        let key = format!(
            "request-in-view-{}-{}-{complete}",
            request.as_str(),
            self.request_serial
        );
        let in_view = window.use_keyed_state(SharedString::from(key), cx, |_, _| {
            Rc::<Cell<Option<Instant>>>::default()
        });
        let in_view = in_view.read(cx).clone();
        self.keys.card = Some(Drawn {
            request,
            in_view: in_view.clone(),
        });
        let watch = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                // Painted after the text, whose end was not in view.
                if read.get() == Read::Unknown {
                    read.set(Read::Partly);
                    window.request_animation_frame();
                }
                let seen = bounds.intersect(&window.content_mask().bounds).size;
                let all = seen.width + px(1.) >= bounds.size.width
                    && seen.height + px(1.) >= bounds.size.height;
                let now = cx.background_executor().now();
                in_view.set(all.then(|| in_view.get().unwrap_or(now)));
            },
        );
        card.relative()
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, _| {
                if event.click_count <= 1 {
                    let card = this.keys.card.as_ref();
                    this.keys.clicked =
                        card.map(|card| (card.request.clone(), this.request_serial));
                }
                this.keys.mouse = true;
            }))
            .child(watch.absolute().inset_0())
    }

    /// Whether the user has had the time to see this request.
    pub(super) fn settled(&self, request: &RequestId, cx: &App) -> bool {
        let now = cx.background_executor().now();
        let card = self.keys.card.as_ref().filter(|c| c.request == *request);
        let since = card.and_then(|card| card.in_view.get());
        since.is_some_and(|since| now.saturating_duration_since(since) >= SETTLE)
    }

    /// Whether an answer that is given now can be meant for this request.
    pub(super) fn takes_answer(&mut self, request: &RequestId, cx: &App) -> bool {
        let mouse = std::mem::take(&mut self.keys.mouse);
        let same = self
            .keys
            .clicked
            .as_ref()
            .is_some_and(|(id, serial)| id == request && *serial == self.request_serial);
        self.settled(request, cx) && (!mouse || same)
    }

    /// Shows more of the request, which can be answered once its end was in view.
    pub(super) fn read_on(&mut self, request: &RequestId, cx: &mut Context<Self>) {
        let shown = self.card.as_ref().is_some_and(|c| c.request.id == *request);
        if shown && self.settled(request, cx) {
            self.page_request(true, cx);
        }
    }

    /// Moves through the request `on` or back by a page. Returns whether it is
    /// longer than its card.
    pub(super) fn page_request(&mut self, on: bool, cx: &mut Context<Self>) -> bool {
        if !self.card.as_ref().is_some_and(|card| card.page(on)) {
            return false;
        }
        // The new lines have only just come into view.
        if let Some(drawn) = &self.keys.card {
            drawn.in_view.set(Some(cx.background_executor().now()));
        }
        cx.notify();
        true
    }

    /// Gives the keyboard back to the composer, unless it is in another field.
    pub(super) fn compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tools.terminal_focused(window, cx)
            && !self.in_another_field(window, cx)
            && !self.form_focused(window, cx)
        {
            self.focus_draft(window, cx);
        }
    }

    /// Inputs outside the composer and the question card own their shortcuts.
    fn in_another_field(&self, window: &Window, cx: &App) -> bool {
        !self.draft_focused(window, cx)
            && !self.form_focused(window, cx)
            && window.context_stack().iter().any(|c| c.contains("Input"))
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
            self.allow_drawn(window, cx);
        }
        self.keys.press_taken = waiting || held;
        self.keys.press_taken
    }

    /// The request that a key can answer now.
    fn drawn(&self) -> Option<RequestId> {
        let card = self.keys.card.as_ref().filter(|_| self.picker.is_none())?;
        Some(card.request.clone())
    }

    fn allow_drawn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.drawn() else { return };
        self.keys.mouse = false;
        if self.can_allow(&request) {
            self.press_answer(&request, Verdict::Once, window, cx);
        } else {
            self.read_on(&request, cx);
        }
    }

    /// A press of the deny key. Returns whether a request took it.
    pub(crate) fn deny_key(
        &mut self,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tools.terminal_focused(window, cx) || self.in_another_field(window, cx) {
            return false;
        }
        let Some(request) = self.drawn() else {
            return false;
        };
        if !held {
            self.keys.mouse = false;
            self.press_answer(&request, Verdict::Deny, window, cx);
        }
        true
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
