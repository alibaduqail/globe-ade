//! One way on for all the threads that a limit of the plan stopped. They share the
//! plan, so they stop together, in several projects.
use super::{Shell, unread};
use crate::{press::Serial, ui::button, usage};
use gpui::*;
use std::time::Duration;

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
            .on_click(cx.listener(|shell, waiting: &Stopped, _, cx| {
                shell.stayed.clone_from(waiting);
                shell.stayed_at = Some(cx.background_executor().now());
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

    /// One click took the time from all of them. This gives it back, while that is still
    /// to come.
    fn stayed_note(&self, cx: &Context<Self>) -> Option<Div> {
        let threads: Vec<_> = self.spaces.iter().flat_map(|s| &s.threads).collect();
        let can = |(id, Serial(at_ms)): &&(EntityId, Serial)| {
            let chat = threads.iter().find(|chat| chat.entity_id() == *id);
            chat.is_some_and(|chat| chat.read(cx).can_go_on_after_all(*at_ms as u64, cx))
        };
        let stayed: Stopped = self.stayed.iter().filter(can).copied().collect();
        let says = match stayed.len() {
            0 => return None,
            1 => "1 thread won’t continue by itself.".into(),
            count => format!("{count} threads won’t continue by themselves."),
        };
        let undo = button("undo-stay-all", "Undo")
            .small()
            .name("Let them continue after all")
            .acts_on(stayed)
            .on_click(cx.listener(|shell, stayed: &Stopped, window, cx| {
                // It is where **Don’t** was, and a double click there means no.
                let now = cx.background_executor().now();
                let just = |at| now.duration_since(at) < Duration::from_millis(600);
                if shell.stayed_at.is_some_and(just) {
                    return;
                }
                shell.stayed.clear();
                let threads = shell.spaces.iter().flat_map(|space| &space.threads);
                let threads: Vec<_> = threads.cloned().collect();
                for (id, Serial(at_ms)) in stayed {
                    if let Some(chat) = threads.iter().find(|chat| chat.entity_id() == *id) {
                        let at_ms = *at_ms as u64;
                        chat.update(cx, |chat, cx| chat.go_on_after_all(at_ms, window, cx));
                    }
                }
                cx.notify();
            }));
        let close = unread::close("stayed", cx, |shell, _| shell.stayed.clear());
        Some(unread::note("stayed-note", says, Some(close), [undo]))
    }

    /// In a single thread, the button is beside the message.
    pub(super) fn limit_note(&self, cx: &Context<Self>) -> Option<Div> {
        let stopped = self.stopped(cx);
        self.limited.replace(stopped.clone());
        if stopped.len() < 2 {
            return self.later_note(cx).or_else(|| self.stayed_note(cx));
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
        let threads = self.spaces.iter().flat_map(|space| &space.threads);
        let others = threads.filter(|chat| chat.read(cx).needs_a_look(cx));
        let others = match others.count() {
            0 => "",
            1 => {
                " One more did, and needs a look first: it has unsent text, or another model or setup is selected now."
            }
            _ => {
                " Others did too, and need a look first: they have unsent text, or another model or setup is selected now."
            }
        };
        let says = format!(
            "{} threads stopped at a limit of your plan.{others}",
            stopped.len()
        );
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
