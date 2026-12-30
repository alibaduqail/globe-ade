//! Restores a removed thread, topic membership or project.
use super::{Shell, TakeBack, shortcuts};
use crate::{
    chat::Chat,
    groups::ThreadGroups,
    history::Visibility,
    ui::{self, button},
};
use globe_core::thread_group::ThreadGroup;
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
    Topic {
        chat: Entity<Chat>,
        group: ThreadGroup,
    },
    Thread {
        chat: Entity<Chat>,
        visibility: Visibility,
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

    pub(super) fn clear_topic_undo(&mut self) {
        let taken = self.undo.as_ref().map(|undo| &undo.taken);
        if matches!(taken, Some(Taken::Topic { .. })) {
            self.undo = None;
        }
    }

    pub(super) fn leave_topic(
        &mut self,
        chat: &Entity<Chat>,
        group: &ThreadGroup,
        cx: &mut Context<Self>,
    ) {
        if self.contains_chat(chat)
            && chat
                .read(cx)
                .with_summary(|s| s.open() && s.group.as_deref() == Some(group))
            && chat.update(cx, |chat, cx| chat.set_topic(Some(group.clone()), None, cx))
        {
            self.offer(
                Taken::Topic {
                    chat: chat.clone(),
                    group: group.clone(),
                },
                format!(
                    "Left topic “{}”",
                    globe_core::readable::visible(&group.name)
                ),
                cx,
            );
        }
    }

    /// Call it before the thread leaves its split view.
    pub(super) fn offer_thread(&mut self, chat: &Entity<Chat>, cx: &mut Context<Self>) {
        let Some(space) = self.spaces.iter().find(|s| s.threads.contains(chat)) else {
            return;
        };
        let before = space.project.groups.clone();
        let mut after = before.clone();
        after.detach(chat.read(cx).id());
        let summary = chat.read(cx).summary();
        let taken = Taken::Thread {
            chat: chat.clone(),
            visibility: summary.visibility,
            shown: space.id() == self.spaces[self.active].id()
                && space.threads[space.selected] == *chat,
            groups: (before, after),
        };
        // First, because the end of a long title is cut.
        let outside = match summary.outside {
            0 => "",
            1 => "1 file not added · ",
            n => &format!("{n} files not added · "),
        };
        let action = match summary.visibility {
            Visibility::Visible => "Settled",
            Visibility::Snoozed { .. } => "Snoozed",
            Visibility::Archived => "Archived",
        };
        let message = format!("{outside}{action} “{}”", summary.title);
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
        if matches!(undo.taken, Taken::Topic { .. }) {
            return false;
        }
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
            Taken::Topic { chat, group } => {
                if self.contains_chat(&chat)
                    && chat
                        .read(cx)
                        .with_summary(|s| s.open() && s.group.is_none())
                {
                    chat.update(cx, |chat, cx| chat.set_topic(None, Some(group), cx));
                }
            }
            Taken::Thread {
                chat,
                visibility,
                shown,
                groups: (before, after),
            } => {
                let holds = |space: &super::Space| space.threads.contains(&chat);
                let Some(index) = self.spaces.iter().position(holds) else {
                    return;
                };
                let current = chat.read(cx).summary();
                if current.visibility != visibility || current.open() {
                    return;
                }
                if visibility == Visibility::Visible {
                    chat.update(cx, |chat, cx| chat.toggle_settled(cx));
                } else if !chat.update(cx, |chat, cx| chat.restore(cx)) {
                    return;
                }
                let groups = &mut self.spaces[index].project.groups;
                if *groups == after {
                    *groups = before;
                }
                if shown {
                    self.open_thread(&chat, window, cx);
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
                    if chat.read(cx).summary().settled {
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
                self.open_selected(vec![root.clone()], window, cx, move |shell, _, _| {
                    let last = shell.spaces.len() - 1;
                    if shell.spaces[last].project.root == root && index < last {
                        let space = shell.spaces.remove(last);
                        shell.spaces.insert(index, space);
                        shell.active = index;
                        shell.slide = None;
                        shell.save();
                    }
                });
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
        let target = match &undo.taken {
            Taken::Thread { chat, .. } | Taken::Topic { chat, .. } => Some(chat.entity_id()),
            _ => None,
        };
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
                        .acts_on((target, undo.message.clone()))
                        .on_click(cx.listener(|this, _, window, cx| this.take_back(window, cx))),
                ),
        )
    }
}
