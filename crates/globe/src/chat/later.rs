//! Goes on by itself once the limit that stopped the work starts again.
use super::Chat;
use crate::{
    models::Catalog,
    press::Serial,
    ui::{Button, button},
    usage,
};
use globe_engine::thread::{Action, State, Thread};
use gpui::*;

/// The provider's clock and this one can differ, and all of the user's agents may
/// go on at once. A little later is sure to be after.
const MARGIN_S: i64 = 60;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

impl Chat {
    /// When the plan lets this thread go on, in seconds since 1970. Nothing as long
    /// as no limit is used up.
    fn free_at(&self, cx: &App) -> Option<i64> {
        let model = self.model(cx);
        // A backend of the user's own has nothing to do with their plan.
        if model.backend.is_some() {
            return None;
        }
        let entry = cx.global::<Catalog>().find(&model);
        let runs = entry.map(|entry| entry.resolved.as_str());
        let runs = runs.or(model.id.as_deref()).unwrap_or_default();
        let limits = usage::plan(model.provider, cx)?;
        usage::free_at(limits, runs, usage::now())
    }

    /// When a thread that a limit stops now would go on, in milliseconds since 1970.
    fn goes_at(&self, cx: &App) -> Option<u64> {
        let at = self.free_at(cx)?.saturating_add(MARGIN_S);
        Some(u64::try_from(at).ok()?.saturating_mul(1000))
    }

    /// The same, if a limit stopped the last reply today and nobody has chosen how to
    /// go on. A thread that has rested for longer has only its own button, because
    /// the user may not remember what it would send.
    pub(crate) fn stopped_until(&self, cx: &App) -> Option<u64> {
        let now_ms = usage::now().as_millisecond();
        let since = u64::try_from(now_ms).ok()?.saturating_sub(DAY_MS);
        let stopped = self.thread.read(|thread| {
            let summary = thread.summary();
            let why = summary.note.as_deref().unwrap_or_default();
            summary.state == State::Failed
                && summary.goes_on_ms.is_none()
                && summary.open()
                && summary.used_ms >= since
                && why.to_lowercase().contains("limit")
        });
        if stopped { self.goes_at(cx) } else { None }
    }

    /// Has the last message go out again then.
    pub(crate) fn continue_at(&mut self, at_ms: u64, window: &mut Window, cx: &mut Context<Self>) {
        let again = true;
        self.change_time(Action::GoOnAt { at_ms, again }, window, cx);
    }

    /// The way on for a thread that a limit stopped. With `again`, the last prompt goes
    /// first, as **Try again** beside it would send it. Without, only the queue goes on,
    /// as **Resume** would.
    pub(super) fn later_button(&self, again: bool, cx: &mut Context<Self>) -> Option<Button> {
        let can = |thread: &Thread| {
            let queue = thread.queue();
            let waits = queue.paused() && !queue.is_empty();
            !thread.busy() && thread.goes_on_ms().is_none() && (again || waits)
        };
        if !self.thread.read(can) {
            return None;
        }
        let at_ms = self.goes_at(cx)?;
        let at = Serial(usize::try_from(at_ms).ok()?);
        let when = usage::when(at_ms, cx)?;
        Some(
            button("go-on-later", format!("Continue {when}"))
                .small()
                .tip("Sends this by itself once the limit starts again, if this computer is awake. Globe’s window can be closed")
                .acts_on(at)
                .on_click(cx.listener(move |this, &Serial(at), w, cx| {
                    let at_ms = at as u64;
                    this.change_time(Action::GoOnAt { at_ms, again }, w, cx);
                })),
        )
    }

    /// When the thread goes on by itself, as words.
    pub(super) fn goes_on(&self, cx: &App) -> Option<String> {
        usage::continues(self.thread.read(Thread::goes_on_ms)?, cx)
    }

    pub(super) fn change_time(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hold();
        self.expect_same_models(cx);
        let _ = self.thread.desk(action);
        self.hear(window, cx);
        cx.notify();
    }

    /// The user stops everything, and that includes what was to go on by itself.
    pub(crate) fn stay(&mut self) {
        if self.thread.read(|thread| thread.goes_on_ms().is_some()) {
            let _ = self.thread.desk(Action::Stay);
        }
    }
}
