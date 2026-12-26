//! Goes on by itself once the limit that stopped the work starts again.
use super::Chat;
use crate::{
    models::Catalog,
    press::Serial,
    ui::{Button, button},
    usage,
};
use globe_core::runtime::Permissions;
use globe_engine::thread::{Action, State, Thread};
use gpui::*;

/// The provider's clock and this one can differ, and all of the user's agents may
/// go on at once. A little later is sure to be after.
const MARGIN_S: i64 = 60;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Whether a reply failed because of a limit of the plan. A busy server also speaks of
/// limits, and then says that it isn't one of the user's.
fn names_a_limit(why: &str) -> bool {
    let why = why.to_lowercase();
    why.contains("limit") && !why.contains("not your usage limit") && !why.contains("rate limit")
}

impl Chat {
    /// When the plan lets this thread go on, in seconds since 1970. Nothing as long
    /// as no limit is used up.
    fn free_at(&self, cx: &App) -> Option<i64> {
        if self.computer.is_some() {
            return None;
        }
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

    /// Whether a prompt sent now would meet a limit that is used up.
    pub(super) fn limited(&self, cx: &App) -> bool {
        self.free_at(cx).is_some()
    }

    /// When a thread that a limit stops now would go on, in milliseconds since 1970.
    fn goes_at(&self, cx: &App) -> Option<u64> {
        let at = self.free_at(cx)?.saturating_add(MARGIN_S);
        Some(u64::try_from(at).ok()?.saturating_mul(1000))
    }

    /// Whether a limit stopped the last reply today and nobody has decided anything
    /// since. A thread that has rested for longer has only its own button, because the
    /// user may not remember what it would send.
    fn stopped_by_limit(&self, cx: &App) -> bool {
        self.at_a_limit() && self.ready_to_go_on(cx)
    }

    /// Whether what waits here would go out as it was written. Whoever has text in the
    /// composer is about to say something else.
    fn ready_to_go_on(&self, cx: &App) -> bool {
        let draft = self.draft_message(cx);
        let ready = self.thread.read(|t| t.all_match(cx.global::<Catalog>()));
        ready && draft.text.trim().is_empty() && draft.pictures.is_empty()
    }

    /// A limit stopped it too, and one click for all threads leaves it out.
    pub(crate) fn needs_a_look(&self, cx: &App) -> bool {
        self.at_a_limit() && !self.ready_to_go_on(cx) && self.goes_at(cx).is_some()
    }

    fn at_a_limit(&self) -> bool {
        if self.computer.is_some() {
            return false;
        }
        let now_ms = u64::try_from(usage::now().as_millisecond()).unwrap_or_default();
        let since = now_ms.saturating_sub(DAY_MS);
        self.thread.read(|thread| {
            let summary = thread.summary();
            let why = summary.note.as_deref().unwrap_or_default();
            summary.state == State::Failed
                && summary.goes_on_ms.is_none()
                && summary.open()
                && summary.used_ms >= since
                && !thread.tries_again()
                && names_a_limit(why)
        })
    }

    /// When such a thread would go on, in milliseconds since 1970.
    pub(crate) fn stopped_until(&self, cx: &App) -> Option<u64> {
        if self.stopped_by_limit(cx) {
            self.goes_at(cx)
        } else {
            None
        }
    }

    /// Has the last message go out again then, if this still waits for somebody to say so.
    pub(crate) fn continue_at(&mut self, at_ms: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.stopped_by_limit(cx) {
            let again = true;
            self.change_time(Action::GoOnAt { at_ms, again }, window, cx);
        }
    }

    /// Whether it could still go on at this time after **Don’t**. Whoever settled it, or
    /// gave it another time, has decided something since.
    pub(crate) fn can_go_on_after_all(&self, at_ms: u64, cx: &App) -> bool {
        // Otherwise it waits for **Use what is selected now**.
        let ready = self.thread.read(|t| t.all_match(cx.global::<Catalog>()));
        let ahead = u64::try_from(usage::now().as_millisecond()).is_ok_and(|now| at_ms > now);
        ready
            && ahead
            && self.thread.read(|thread| {
                let summary = thread.summary();
                let waits = summary.open() && summary.queued > 0;
                waits && summary.goes_on_ms.is_none() && !thread.busy()
            })
    }

    /// Takes back **Don’t**, from outside of the thread.
    pub(crate) fn go_on_after_all(&mut self, at_ms: u64, w: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_on_after_all(at_ms, cx) {
            let again = false;
            self.change_time(Action::GoOnAt { at_ms, again }, w, cx);
        }
    }

    /// The way on for a thread that a limit stopped. With `again`, the last prompt goes
    /// first, as **Try again** beside it would send it. Without, only the queue goes on,
    /// as **Resume** would.
    pub(super) fn later_button(&self, again: bool, cx: &mut Context<Self>) -> Option<Button> {
        let catalog = cx.global::<Catalog>();
        let can = |thread: &Thread| {
            let queue = thread.queue();
            let waits = queue.paused() && !queue.is_empty();
            // Otherwise the queue needs another yes first, and asks for it.
            let ready = thread.all_match(catalog);
            !thread.busy() && thread.goes_on_ms().is_none() && ready && (again || waits)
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
        if !self.allows(&action) {
            return;
        }
        self.hold();
        self.expect_same_models(cx);
        let _ = self.thread.desk(action);
        self.hear(window, cx);
        cx.notify();
    }

    /// Whether it goes on by itself, and then asks before it does much.
    pub(crate) fn asks_later(&self) -> bool {
        self.thread.read(|thread| {
            let permissions = thread.record().permissions;
            thread.goes_on_ms().is_some()
                && matches!(
                    permissions,
                    Permissions::Manual | Permissions::Plan | Permissions::Edits
                )
        })
    }

    /// **Don’t**, from outside of the thread.
    pub(crate) fn stay_here(&mut self, cx: &mut Context<Self>) {
        self.stay();
        self.follow_quiet(cx);
    }

    /// The user stops everything, and that includes what was to go on by itself.
    pub(crate) fn stay(&mut self) {
        if self.thread.read(Thread::may_go_on) {
            let _ = self.thread.desk(Action::Stay);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::names_a_limit;

    #[test]
    fn only_a_limit_of_the_plan_counts() {
        for why in [
            "You've hit your weekly limit · resets 3pm",
            "Claude usage limit reached",
            "You've hit your usage limit. Try again later.",
        ] {
            assert!(names_a_limit(why), "{why}");
        }
        for why in [
            "Server is temporarily limiting requests (not your usage limit)",
            "Rate limit exceeded for this organization",
            "The network is down",
        ] {
            assert!(!names_a_limit(why), "{why}");
        }
    }
}
