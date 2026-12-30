//! Preview the latest completed comparison. This uses a pair of immutable
//! snapshots so that editing a file after a reply does not change its counts.
use super::{Chat, checkout::Page, tools::Opening};
use crate::{
    press::{Press, Serial},
    review, ui,
};
use globe_core::git::{self, Lines, Stop, Target};
use globe_engine::thread::{Thread, TurnChanges};
use gpui::{prelude::*, *};

pub(super) struct Snapshot {
    folder: Target,
    turn: TurnChanges,
    stop: Stop,
    stats: Option<(usize, Lines)>,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        self.stop.now();
    }
}

impl Snapshot {
    fn current(&self, thread: &Thread) -> bool {
        let record = thread.record();
        if record.turn_count() != self.turn.number || record.worktree() != Some(&self.folder.tree) {
            return false;
        }
        let Some(source) = record.sources.get(&(self.turn.number - 1)) else {
            return false;
        };
        let Ok((before, after)) = &self.turn.snapshots else {
            return false;
        };
        source.kept.as_ref() == Some(before) && source.after.as_ref() == Some(after)
    }
}

impl Chat {
    pub(super) fn turn_summary(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if self.bringing() || self.thread.busy() || !self.thread.read(Thread::reviewable) {
            return None;
        }
        if !self
            .last_edit
            .as_ref()
            .is_some_and(|saved| self.thread.read(|thread| saved.current(thread)))
        {
            self.last_edit = None;
            let (folder, turn) = self.thread.read(|thread| {
                let index = thread.record().turn_count().checked_sub(1)?;
                Some((thread.target()?, thread.review_for(index)?))
            })?;
            let (before, after) = turn.snapshots.as_ref().ok()?.clone();
            if before == after {
                return None;
            }
            let stop = Stop::default();
            let job = stop.clone();
            let stores = turn.stores.clone();
            let target = folder.clone();
            self.last_edit = Some(Snapshot {
                folder,
                turn,
                stop: stop.clone(),
                stats: None,
            });
            let count = cx.background_spawn(async move {
                let (files, _) = git::during_turn(&target, &before, &after, &stores, &job).ok()?;
                (!files.is_empty()).then(|| (files.len(), review::total(&files)))
            });
            cx.spawn(async move |chat, cx| {
                if let Some(stats) = count.await {
                    let _ = chat.update(cx, |chat, cx| {
                        if !stop.stopped()
                            && let Some(snapshot) = &mut chat.last_edit
                            && chat.thread.read(|thread| snapshot.current(thread))
                        {
                            snapshot.stats = Some(stats);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        let snapshot = self.last_edit.as_ref()?;
        let (count, lines) = snapshot.stats?;
        let number = snapshot.turn.number;
        let text = if count == 1 {
            "1 changed file".into()
        } else {
            format!("{count} changed files")
        };
        let label = format!(
            "Review turn {number}, {text}, {} lines added, {} removed",
            lines.added, lines.removed
        );
        let button = div()
            .id("last-turn-changes")
            .debug_selector(move || format!("last-turn-{number}"))
            .role(Role::Button)
            .aria_label(label)
            .cursor_pointer()
            .w_full()
            .min_w_0()
            .h(ui::pt(36.))
            .px(ui::pt(12.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_1()
            .border_color(ui::BORDER)
            .hover(|row| row.bg(ui::HOVER))
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED)
            .child(div().text_color(ui::TEXT).truncate().child(text))
            .child(review::counts(lines, cx))
            .child(div().flex_1())
            .child(div().truncate().child(format!("Review turn {number}")))
            .acts_on((self.thread.id().to_owned(), Serial(number)))
            .on_click(
                cx.listener(|chat, (_, number): &(String, Serial), window, cx| {
                    if let Some(current) = &chat.last_edit
                        && current.turn.number == number.0
                        && matches!(chat.page, Page::Chat)
                        && !chat.bringing()
                        && chat.thread.read(|thread| {
                            !thread.busy()
                                && thread.reviewable()
                                && current.current(thread)
                                && thread.target().as_ref() == Some(&current.folder)
                        })
                    {
                        let turn = current.turn.clone();
                        chat.picker = None;
                        chat.hold();
                        chat.open(Opening::Changes(Some(Box::new(turn))), window, cx);
                    }
                }),
            );
        Some(div().w_full().child(button))
    }
}
