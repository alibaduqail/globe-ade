//! Goes on by itself once the limit that stopped the work starts again.
use super::Chat;
use crate::{
    models::Catalog,
    press::Serial,
    ui::{Button, button},
    usage,
};
use globe_engine::thread::{Action, Thread};
use gpui::*;

/// The provider's clock and this one can differ, and all of the user's agents may
/// go on at once. A little later is sure to be after.
const MARGIN_S: i64 = 60;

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

    /// The way on for a thread that a limit stopped.
    pub(super) fn later_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let can = |thread: &Thread| thread.goes_on_ms().is_none() && thread.can_go_on_later();
        if !self.thread.read(can) {
            return None;
        }
        let at = self.free_at(cx)?.saturating_add(MARGIN_S);
        let at = Serial(usize::try_from(at).ok()?.saturating_mul(1000));
        let when = usage::when(at.0 as u64, cx)?;
        Some(
            button("go-on-later", format!("Continue {when}"))
                .small()
                .tip("Send this by itself once the limit starts again, also with the window closed")
                .acts_on(at)
                .on_click(cx.listener(|this, &Serial(at), w, cx| {
                    this.go_on_at(Some(at as u64), w, cx);
                })),
        )
    }

    /// When the thread goes on by itself, as words.
    pub(super) fn goes_on(&self, cx: &App) -> Option<String> {
        let at = self.thread.read(Thread::goes_on_ms)?;
        Some(format!("Continues {}", usage::when(at, cx)?))
    }

    pub(super) fn go_on_at(
        &mut self,
        at_ms: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hold();
        self.expect_same_models(cx);
        let _ = self.thread.desk(Action::GoOnAt(at_ms));
        self.hear(window, cx);
        cx.notify();
    }
}
