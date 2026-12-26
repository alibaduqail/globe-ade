//! One way on for all the threads that a limit of the plan stopped. They share the
//! plan, so they stop together, in several projects.
use super::{Shell, unread};
use crate::{press::Serial, ui::button, usage};
use gpui::*;

/// Those threads, each with the time that it can go on, in milliseconds since 1970.
pub(super) type Stopped = Vec<(EntityId, Serial)>;

impl Shell {
    fn stopped(&self, cx: &App) -> Stopped {
        let threads = self.spaces.iter().flat_map(|space| &space.threads);
        let stopped = threads.filter_map(|chat| {
            let at_ms = chat.read(cx).stopped_until(cx)?;
            Some((chat.entity_id(), Serial(usize::try_from(at_ms).ok()?)))
        });
        stopped.collect()
    }

    /// What is left of a plan changed. The sidebar has to say so if that is what
    /// these threads wait for.
    pub(super) fn follow_limits(&self, cx: &mut Context<Self>) {
        if self.stopped(cx) != *self.limited.borrow() {
            cx.notify();
        }
    }

    /// In a single thread, the button is beside the message.
    pub(super) fn limit_note(&self, cx: &Context<Self>) -> Option<Div> {
        let stopped = self.stopped(cx);
        self.limited.replace(stopped.clone());
        let (_, first) = stopped.first().filter(|_| stopped.len() > 1)?;
        let same = stopped.iter().all(|(_, at)| at == first);
        let when = usage::when(first.0 as u64, cx).filter(|_| same);
        let label = match when {
            Some(when) => format!("Continue them {when}"),
            None => "Continue them once they can".into(),
        };
        let names = self.spaces.iter().flat_map(|space| {
            let among = |chat: &&Entity<_>| stopped.iter().any(|(id, _)| *id == chat.entity_id());
            space.threads.iter().filter(among).map(|chat| {
                let title = chat.read(cx).summary().title.into_owned();
                format!("“{title}” in {}", space.project.name())
            })
        });
        let names: Vec<_> = names.collect();
        let says = format!("{} threads stopped at a limit of your plan.", stopped.len());
        let all = button("continue-all", label)
            .small()
            .tip(format!(
                "Sends the last message of each again once the limit starts again, and then what is queued behind it, if this computer is awake.\n{}",
                names.join("\n")
            ))
            .acts_on(stopped)
            .on_click(cx.listener(|shell, stopped: &Stopped, window, cx| {
                let threads = shell.spaces.iter().flat_map(|space| &space.threads);
                let threads: Vec<_> = threads.cloned().collect();
                for (id, Serial(at_ms)) in stopped {
                    if let Some(chat) = threads.iter().find(|chat| chat.entity_id() == *id) {
                        let at_ms = *at_ms as u64;
                        chat.update(cx, |chat, cx| chat.continue_at(at_ms, window, cx));
                    }
                }
                cx.notify();
            }));
        Some(unread::note("limit-note", says, None, [all]))
    }
}
