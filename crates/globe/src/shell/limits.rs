//! One way on for all the threads that a limit of the plan stopped. They share the
//! plan, so they stop together, in several projects.
use super::{Shell, unread};
use crate::{chat::Chat, press::Fixed, ui::button, usage};
use gpui::*;

impl Shell {
    /// The threads that a limit stopped and that wait for nobody yet, each with the
    /// time that it can go on, in milliseconds since 1970.
    fn stopped(&self, cx: &App) -> Vec<(Entity<Chat>, u64)> {
        let threads = self.spaces.iter().flat_map(|space| &space.threads);
        let stopped =
            threads.filter_map(|chat| Some((chat.clone(), chat.read(cx).stopped_until(cx)?)));
        stopped.collect()
    }

    /// In a single thread, the button is beside the message.
    pub(super) fn limit_note(&self, cx: &Context<Self>) -> Option<Div> {
        let stopped = self.stopped(cx);
        let (_, first) = stopped.first().filter(|_| stopped.len() > 1)?;
        let same = stopped.iter().all(|(_, at)| at == first);
        let when = usage::when(*first, cx).filter(|_| same);
        let label = match when {
            Some(when) => format!("Continue them {when}"),
            None => "Continue them once they can".into(),
        };
        let all = button("continue-all", label)
            .small()
            .tip("Sends each last message again once the limit starts again, if this computer is awake")
            .acts_on(Fixed)
            .on_click(cx.listener(|shell, _, window, cx| {
                for (chat, at_ms) in shell.stopped(cx) {
                    chat.update(cx, |chat, cx| chat.continue_at(at_ms, window, cx));
                }
                cx.notify();
            }));
        let says = format!("{} threads stopped at a limit of your plan.", stopped.len());
        Some(unread::note("limit-note", says, None, [all]))
    }
}
