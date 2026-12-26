//! Takes back the last thread that was settled, or the last space that was
//! removed.
use super::{Shell, TakeBack, shortcuts};
use crate::{
    chat::Chat,
    groups::ThreadGroups,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// How long the bar stays.
const OFFERED: Duration = Duration::from_secs(10);
/// A second press this soon was meant for what has just gone.
const REPEAT: Duration = Duration::from_secs(1);

enum Taken {
    Thread {
        chat: Entity<Chat>,
        /// It was on screen, so it returns there.
        shown: bool,
        /// The groups of its space, before and after it left.
        groups: (ThreadGroups, ThreadGroups),
    },
    /// Several tries at the same thing.
    Tries {
        chats: Vec<Entity<Chat>>,
        /// The groups of their space, before and after they left.
        groups: (ThreadGroups, ThreadGroups),
    },
    Space {
        root: PathBuf,
        index: usize,
    },
}

pub(super) struct Undo {
    taken: Taken,
    message: String,
    /// When the key that took it last came down.
    pressed: Instant,
    _ends: Task<()>,
}

impl Shell {
    fn offer(&mut self, taken: Taken, message: String, cx: &mut Context<Self>) {
        let ends = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OFFERED).await;
            let _ = this.update(cx, |shell, cx| {
                shell.undo = None;
                cx.notify();
            });
        });
        self.undo = Some(Undo {
            taken,
            message,
            pressed: cx.background_executor().now(),
            _ends: ends,
        });
        cx.notify();
    }

    /// Call it before the thread leaves its group.
    pub(super) fn offer_thread(&mut self, chat: &Entity<Chat>, cx: &mut Context<Self>) {
        let Some(space) = self.spaces.iter().find(|s| s.threads.contains(chat)) else {
            return;
        };
        let before = space.project.groups.clone();
        let mut after = before.clone();
        after.detach(chat.read(cx).id());
        let taken = Taken::Thread {
            chat: chat.clone(),
            shown: space.threads[space.selected] == *chat,
            groups: (before, after),
        };
        let summary = chat.read(cx).summary();
        // First, because the end of a long title is cut.
        let outside = match summary.outside {
            0 => "",
            1 => "1 file not added · ",
            n => &format!("{n} files not added · "),
        };
        let message = format!("{outside}Settled “{}”", summary.title);
        self.offer(taken, message, cx);
    }

    /// Settles all of these, and takes all of them back at once.
    pub(super) fn settle_all(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let threads = self.spaces.iter().flat_map(|space| &space.threads);
        let listed = threads.filter(|chat| {
            let chat = chat.read(cx);
            ids.iter().any(|id| id == chat.id()) && chat.summary().open()
        });
        let listed: Vec<_> = listed.cloned().collect();
        let holds = |space: &&super::Space| listed.iter().any(|chat| space.threads.contains(chat));
        let Some(before) = self
            .spaces
            .iter()
            .find(holds)
            .map(|s| s.project.groups.clone())
        else {
            return;
        };
        let mut after = before.clone();
        let mut files = 0;
        for chat in &listed {
            files += chat.read(cx).with_summary(|chat| chat.outside);
            after.detach(chat.read(cx).id());
            chat.update(cx, |chat, cx| chat.toggle_settled(cx));
        }
        let tries = match listed.len() {
            1 => "Settled the other try".to_owned(),
            count => format!("Settled {count} other tries"),
        };
        let message = match files {
            0 => tries,
            1 => format!("1 file not added · {tries}"),
            n => format!("{n} files not added · {tries}"),
        };
        // Each of them offers itself once this is through, and this one comes last.
        let shell = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, cx| {
                let taken = Taken::Tries {
                    chats: listed,
                    groups: (before, after),
                };
                shell.offer(taken, message, cx);
            });
        });
    }

    pub(super) fn offer_space(&mut self, root: PathBuf, index: usize, cx: &mut Context<Self>) {
        let name = self.removed.last().map(|project| project.name());
        let message = format!("Removed “{}”", name.unwrap_or_default());
        self.offer(Taken::Space { root, index }, message, cx);
    }

    /// Whether something went a moment ago, so that this press is the second
    /// half of a double one or a key held down.
    pub(super) fn just_took(&mut self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        let Some(undo) = &mut self.undo else {
            return false;
        };
        let again = now - undo.pressed < REPEAT;
        undo.pressed = now;
        again
    }

    pub(super) fn take_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(undo) = self.undo.take() else {
            return;
        };
        cx.notify();
        match undo.taken {
            Taken::Thread {
                chat,
                shown,
                groups: (before, after),
            } => {
                let holds = |space: &super::Space| space.threads.contains(&chat);
                let Some(index) = self.spaces.iter().position(holds) else {
                    return;
                };
                if chat.read(cx).summary().open() {
                    return;
                }
                chat.update(cx, |chat, cx| chat.toggle_settled(cx));
                let groups = &mut self.spaces[index].project.groups;
                if *groups == after {
                    *groups = before;
                }
                if shown {
                    self.switch(index, window, cx);
                    self.select_thread(chat.entity_id(), window, cx);
                } else {
                    self.save();
                    self.focus_page(window, cx);
                }
            }
            Taken::Tries {
                chats,
                groups: (before, after),
            } => {
                for chat in &chats {
                    if !chat.read(cx).summary().open() {
                        chat.update(cx, |chat, cx| chat.toggle_settled(cx));
                    }
                }
                let holds = |space: &&mut super::Space| {
                    chats.iter().any(|chat| space.threads.contains(chat))
                };
                if let Some(space) = self.spaces.iter_mut().find(holds)
                    && space.project.groups == after
                {
                    space.project.groups = before;
                }
                self.save();
            }
            Taken::Space { root, index } => {
                self.open_folders(vec![root.clone()], window, cx);
                let last = self.spaces.len() - 1;
                if self.spaces[last].project.root == root && index < last {
                    let space = self.spaces.remove(last);
                    self.spaces.insert(index, space);
                    self.active = index;
                    self.slide = None;
                    self.save();
                }
            }
        }
    }

    /// Whether the undo key belongs to a text field. An empty composer has
    /// nothing worth taking back.
    fn undo_is_for_text(&self, window: &Window, cx: &App) -> bool {
        let writing = window.context_stack().iter().any(|c| c.contains("Input"));
        writing
            && !self
                .focused_chat(window, cx)
                .read(cx)
                .composes_nothing(window, cx)
    }

    pub(super) fn undo_key(root: Div, cx: &mut Context<Self>) -> Div {
        root.on_action(cx.listener(|this, _: &TakeBack, window, cx| {
            if this.undo.is_none() || this.undo_is_for_text(window, cx) {
                cx.propagate();
            } else {
                this.take_back(window, cx);
            }
        }))
    }

    pub(super) fn undo_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let undo = self.undo.as_ref()?;
        Some(
            div()
                .debug_selector(|| "undo-bar".into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(8.))
                .h(px(36.))
                .pl(px(11.))
                .pr(px(6.))
                .rounded(px(9.))
                .bg(ui::SIDE_SELECTED)
                .text_size(px(12.))
                .text_color(ui::STRONG)
                .child(
                    div()
                        .id("undo-message")
                        .role(Role::Status)
                        .aria_label(undo.message.clone())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(undo.message.clone()),
                )
                .child(
                    button("undo", "Undo")
                        .small()
                        .tip(format!("Undo  {}", shortcuts::label(&TakeBack, cx)))
                        .acts_on(undo.message.clone())
                        .on_click(cx.listener(|this, _, window, cx| this.take_back(window, cx))),
                ),
        )
    }
}
