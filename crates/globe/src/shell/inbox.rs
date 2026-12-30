//! The inbox changes the sidebar, never the project a new message goes to.
//! Painting and keyboard navigation take the same order from thread summaries.
use super::{Page, Shell, Space, status};
use crate::{
    chat::{Chat, State, Summary},
    glyph,
    history::millis,
    ui::{self, button, pt},
    work::{self, Part},
};
use gpui::{prelude::*, *};
use std::{collections::HashMap, time::SystemTime};

#[derive(Default)]
pub(super) struct Inbox {
    pub open: bool,
    expanded: bool,
    scroll: UniformListScrollHandle,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Question,
    Failure,
    Running,
    Reply,
    Snoozed,
}

impl Kind {
    fn of(chat: &Summary) -> Option<Self> {
        if chat.needs_attention {
            return Some(Self::Question);
        }
        if chat.settled || chat.vacant {
            return None;
        }
        match chat.state {
            State::Failed | State::Error | State::CutOff => Some(Self::Failure),
            _ if chat.at_work || chat.commands => Some(Self::Running),
            State::Done | State::Stopped => Some(Self::Reply),
            _ => None,
        }
    }

    fn can_snooze(self) -> bool {
        matches!(self, Self::Running | Self::Reply)
    }
}

/// Indices live only for one pass over the list. A press names the chat itself.
struct Row {
    space: usize,
    thread: usize,
    kind: Kind,
}

impl Row {
    fn chat<'a>(&self, shell: &'a Shell) -> &'a Entity<Chat> {
        &shell.spaces[self.space].threads[self.thread]
    }
}

impl Space {
    /// A question or failure can arrive while the window is closed.
    pub(super) fn wake_loaded(&mut self, chats: &[Entity<Chat>], cx: &App) -> bool {
        let snoozed = &mut self.project.snoozed;
        if snoozed.is_empty() {
            return false;
        }
        let before = snoozed.len();
        for thread in chats {
            let chat = thread.read(cx);
            if snoozed.contains(chat.id())
                && !chat.with_summary(|s| Kind::of(&s).is_some_and(Kind::can_snooze))
            {
                snoozed.remove(chat.id());
            }
        }
        snoozed.len() != before
    }
}

impl Shell {
    pub(super) fn toggle_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inbox.open = !self.inbox.open;
        self.slide = None;
        if !self.inbox.open {
            self.spaces[self.active].reveal = true;
        }
        if self.sidebar_collapsed {
            self.toggle_sidebar(window, cx);
        }
        cx.notify();
    }

    pub(super) fn wake_inbox(&mut self, thread: &Entity<Chat>, summary: &Summary, cx: &App) {
        if !Kind::of(summary).is_some_and(Kind::can_snooze) {
            self.set_snoozed(thread, false, cx);
        }
    }

    fn set_snoozed(&mut self, thread: &Entity<Chat>, snooze: bool, cx: &App) -> bool {
        let chat = thread.read(cx);
        let id = chat.id();
        let Some(space) = self
            .spaces
            .iter_mut()
            .find(|s| s.project.snoozed.contains(id) != snooze && s.threads.contains(thread))
        else {
            return false;
        };
        if snooze {
            // A request may have arrived between the press and the release.
            if !chat.with_summary(|s| Kind::of(&s).is_some_and(Kind::can_snooze)) {
                return false;
            }
            space.project.snoozed.insert(id.to_owned());
        } else {
            space.project.snoozed.remove(id);
        }
        self.save();
        true
    }

    /// Questions are oldest first. Ties survive a space switch or a late load.
    fn inbox_rows(&self, cx: &App) -> (Vec<Row>, usize) {
        let mut rows = Vec::new();
        let mut snoozed = 0;
        for (space, home) in self.spaces.iter().enumerate() {
            for (thread, entity) in home.threads.iter().enumerate() {
                let chat = entity.read(cx);
                let id = chat.id();
                chat.with_summary(|summary| {
                    let Some(mut kind) = Kind::of(&summary) else {
                        return;
                    };
                    if kind.can_snooze() && home.project.snoozed.contains(id) {
                        snoozed += 1;
                        if !self.inbox.expanded {
                            return;
                        }
                        kind = Kind::Snoozed;
                    }
                    let order = match kind {
                        Kind::Question => summary.asked_ms.unwrap_or(summary.used_ms),
                        _ => u64::MAX - summary.used_ms,
                    };
                    let key = (kind, order, &home.project.root, id);
                    rows.push((
                        key,
                        Row {
                            space,
                            thread,
                            kind,
                        },
                    ));
                });
            }
        }
        rows.sort_unstable_by_key(|(key, _)| *key);
        (rows.into_iter().map(|(_, row)| row).collect(), snoozed)
    }

    pub(super) fn inbox_threads(&self, cx: &App) -> Vec<Entity<Chat>> {
        let (rows, _) = self.inbox_rows(cx);
        rows.iter().map(|row| row.chat(self).clone()).collect()
    }

    /// Next Needs You cycles through questions, then unread news, then reviews.
    /// Looking inside the snoozed section doesn't put its replies back in the queue.
    pub(super) fn next_inbox_waiting(&self, cx: &App) -> Option<Entity<Chat>> {
        let (rows, _) = self.inbox_rows(cx);
        let mut waiting = Vec::new();
        let mut review = Vec::new();
        for row in rows {
            let thread = row.chat(self);
            if row.kind != Kind::Question && !waiting.is_empty() {
                break;
            }
            match row.kind {
                Kind::Question => waiting.push(thread.clone()),
                Kind::Failure | Kind::Reply => {
                    let (news, needs_review) =
                        thread.read(cx).with_summary(|s| (s.unread, s.to_review()));
                    if news {
                        return Some(thread.clone());
                    }
                    if needs_review {
                        review.push(thread.clone());
                    }
                }
                Kind::Running | Kind::Snoozed => {}
            }
        }
        self.after_open(if waiting.is_empty() { review } else { waiting })
    }

    pub(super) fn inbox_list(&mut self, cx: &mut Context<Self>) -> Div {
        let (rows, snoozed) = self.inbox_rows(cx);
        if snoozed == 0 {
            self.inbox.expanded = false;
        }
        let active = &mut self.spaces[self.active];
        if std::mem::take(&mut active.reveal)
            && let Some(at) = rows
                .iter()
                .position(|row| row.space == self.active && row.thread == active.selected)
        {
            self.inbox
                .scroll
                .scroll_to_item(at, ScrollStrategy::Nearest);
        }
        let mut list = div()
            .debug_selector(|| "inbox".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col();
        if snoozed > 0 {
            let expanded = self.inbox.expanded;
            let action = if expanded {
                "Hide snoozed"
            } else {
                "Show snoozed"
            };
            let first = if expanded { 0 } else { rows.len() };
            list = list.child(
                button("inbox-snoozed", format!("{action} ({snoozed})"))
                    .small()
                    .quiet()
                    .justify_start()
                    .text_color(ui::SIDE_MUTED)
                    .child(
                        if expanded { glyph::OPEN } else { glyph::CLOSED }
                            .draw(pt(14.), ui::SIDE_MUTED),
                    )
                    .child(format!("Snoozed ({snoozed})"))
                    .acts_on(action)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.inbox.expanded = !expanded;
                        this.inbox
                            .scroll
                            .scroll_to_item_strict(first, ScrollStrategy::Top);
                        cx.notify();
                    })),
            );
        }
        if rows.is_empty() {
            return list.child(
                div()
                    .debug_selector(|| "inbox-empty".into())
                    .p(pt(10.))
                    .text_size(pt(13.))
                    .text_color(ui::SIDE_MUTED)
                    .child("Nothing in your inbox"),
            );
        }
        // Two folders can have the same name. Use their space numbers as the
        // keyboard does, and leave the whole path in the tooltip.
        let mut names = HashMap::new();
        for space in &self.spaces {
            *names.entry(space.project.name()).or_insert(0) += 1;
        }
        let shell = cx.entity();
        let items = uniform_list("inbox-rows", rows.len(), move |range, _, cx| {
            shell.update(cx, |this, cx| {
                range
                    .map(|at| {
                        let row = &rows[at];
                        let mut name = this.spaces[row.space].project.name();
                        if names.get(&name).is_some_and(|&n| n > 1) {
                            name = format!("{} · {name}", row.space + 1);
                        }
                        this.inbox_row(row, name, cx)
                    })
                    .collect()
            })
        })
        .track_scroll(&self.inbox.scroll)
        .size_full();
        list.child(div().flex_1().min_h_0().overflow_hidden().child(items))
    }

    fn inbox_row(&self, row: &Row, name: String, cx: &Context<Self>) -> Div {
        work::drew(Part::ThreadRow);
        let (space, index) = (row.space, row.thread);
        let home = &self.spaces[space];
        let project = &home.project;
        let thread = row.chat(self);
        let id = thread.entity_id();
        let chat = thread.read(cx).summary();
        let active = space == self.active && home.page == Page::Chat && index == home.selected;
        let now = millis(SystemTime::now());
        let state = match row.kind {
            Kind::Snoozed => "Snoozed",
            Kind::Question => "Needs you",
            Kind::Running if chat.commands && !chat.at_work => "Running",
            Kind::Reply if chat.unread && chat.state == State::Done => "New reply",
            Kind::Reply if chat.state == State::Done => "Reply",
            _ => status::state(&chat),
        };
        let line = status::line(&chat, None, now, cx);
        let detail = format!("{state} · {line}");
        let tip = format!(
            "{name} · {}\n{}",
            project.root.display(),
            status::tip(&chat, now, cx)
        );
        let target = thread.clone();
        let action = match row.kind {
            Kind::Snoozed => Some("Unsnooze"),
            kind if kind.can_snooze() => Some("Snooze"),
            _ => None,
        };
        let body = button(
            ("inbox-open", id),
            format!("{name}, {}, {detail}", chat.title),
        )
        .tip(tip)
        .quiet()
        .w_full()
        .h(pt(63.))
        .px(pt(7.))
        .flex_col()
        .items_start()
        .selected(active)
        .when(active, |s| s.bg(ui::SIDE_SELECTED))
        .child(
            div()
                .debug_selector(move || format!("inbox-project-{space}-{index}"))
                .flex()
                .items_center()
                .gap(pt(4.))
                .w_full()
                .when(action.is_some(), |s| s.pr(pt(67.)))
                .text_color(ui::SIDE_MUTED)
                .text_size(pt(11.))
                .line_height(pt(17.))
                .child(project.emblem(14.))
                .child(div().min_w_0().truncate().child(name.clone())),
        )
        .child(
            div()
                .w_full()
                .truncate()
                .text_size(pt(14.))
                .line_height(pt(20.))
                .when(chat.unread, |s| s.font_weight(FontWeight::BOLD))
                .child(chat.title.to_string()),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(pt(4.))
                .text_size(pt(11.))
                .line_height(pt(17.))
                .text_color(ui::SIDE_MUTED)
                .children(status::Mark::of(&chat).map(|mark| mark.icon(px(13.), cx)))
                .child(div().min_w_0().truncate().child(detail)),
        )
        .acts_on(id)
        .on_click(cx.listener(move |this, _, w, cx| this.open_thread(&target, w, cx)));
        div()
            .debug_selector(move || format!("inbox-thread-{space}-{index}"))
            .w_full()
            .h(pt(66.))
            .relative()
            .child(body)
            .when_some(action, |s, action| {
                let target = thread.clone();
                let snooze = row.kind != Kind::Snoozed;
                let tip = if snooze {
                    "Hide from the inbox until this thread needs you or fails"
                } else {
                    "Return to the inbox without opening the thread"
                };
                s.child(
                    div()
                        .debug_selector(move || format!("inbox-snooze-{space}-{index}"))
                        .absolute()
                        .top_0()
                        .right_0()
                        .child(
                            button(("inbox-snooze", id), action)
                                .name(format!("{action} {}, {name}", chat.title))
                                .small()
                                .quiet()
                                .text_size(pt(11.))
                                .text_color(ui::SIDE_MUTED)
                                .tip(tip)
                                .acts_on((id, action))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.set_snoozed(&target, snooze, cx) {
                                        if window.last_input_was_keyboard() {
                                            this.focus_message(window, cx);
                                        }
                                        cx.notify();
                                    }
                                })),
                        ),
                )
            })
    }
}
