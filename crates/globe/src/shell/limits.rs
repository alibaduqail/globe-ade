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

    /// Several threads go on by themselves later, in any project. The user can look once
    /// more before they leave, and take all of it back.
    fn later_note(&self, cx: &Context<Self>) -> Option<Div> {
        let threads = self.spaces.iter().flat_map(|space| &space.threads);
        let waiting = threads.filter_map(|chat| {
            let at_ms = chat.read(cx).with_summary(|chat| chat.goes_on_ms)?;
            Some((chat.entity_id(), Serial(usize::try_from(at_ms).ok()?)))
        });
        let waiting: Stopped = waiting.collect();
        let (_, first) = waiting.first().filter(|_| waiting.len() > 1)?;
        let same = waiting.iter().all(|(_, at)| at == first);
        let when = usage::when(first.0 as u64, cx).filter(|_| same);
        let threads = self.spaces.iter().flat_map(|space| &space.threads);
        let asks = threads.filter(|chat| chat.read(cx).asks_later()).count();
        let asks = match asks {
            0 => String::new(),
            1 => " 1 of them stops at its first question.".into(),
            n if n == waiting.len() => " Each stops at its first question.".into(),
            n => format!(" {n} of them stop at their first question."),
        };
        let says = match when {
            Some(when) => format!("{} threads continue {when}.{asks}", waiting.len()),
            None => format!(
                "{} threads continue by themselves later.{asks}",
                waiting.len()
            ),
        };
        let stay = button("stay-all", "Don’t")
            .small()
            .name("Don’t continue any of them by itself")
            .tip("Keeps their messages there until you resume each of them")
            .acts_on(waiting)
            .on_click(cx.listener(|shell, _: &Stopped, _, cx| {
                // Also those that would only continue once the user undoes a change.
                let threads = shell.spaces.iter().flat_map(|space| &space.threads);
                let threads: Vec<_> = threads.cloned().collect();
                for chat in threads {
                    chat.update(cx, |chat, cx| chat.stay_here(cx));
                }
                cx.notify();
            }));
        Some(unread::note("later-note", says, None, [stay]))
    }

    /// In a single thread, the button is beside the message.
    pub(super) fn limit_note(&self, cx: &Context<Self>) -> Option<Div> {
        let stopped = self.stopped(cx);
        self.limited.replace(stopped.clone());
        if stopped.len() < 2 {
            return self.later_note(cx);
        }
        let (_, first) = stopped.first()?;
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
