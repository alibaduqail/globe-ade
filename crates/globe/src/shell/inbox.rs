//! The sidebar can show grouped threads, a project filter, or an inbox ordered by
//! what needs attention. The inbox can hide a reply without changing its visibility
//! in the rest of the app. Each view paints and navigates the same ordered rows.
use super::{Page, Shell, Space, status, thread_groups::Row};
use crate::{
    chat::{Chat, State, Summary},
    glyph,
    history::{Visibility, millis},
    ui::{self, button, pt},
    work::{self, Part},
};
use gpui::{prelude::*, *};
use std::{collections::HashMap, time::SystemTime};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    All,
    Project,
    /// Return to the previous list when the inbox closes.
    Inbox {
        filtered: bool,
    },
}

#[derive(Default)]
pub(super) struct Inbox {
    pub scope: Scope,
    pub scroll: ScrollHandle,
    pub show_snoozed: bool,
    pub show_settled: bool,
    pub show_working: bool,
    expanded: bool,
    attention_scroll: UniformListScrollHandle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shelf {
    Attention,
    Pinned,
    Active,
    Working,
    Snoozed,
    Settled,
}

impl Shelf {
    const ALL: [Self; 6] = [
        Self::Attention,
        Self::Pinned,
        Self::Active,
        Self::Working,
        Self::Snoozed,
        Self::Settled,
    ];
}

pub(super) struct Entry {
    pub project: usize,
    pub row: Row,
}

impl Shell {
    pub(super) fn all_projects(&self) -> bool {
        self.spaces.len() > 1 && self.inbox.scope == Scope::All
    }

    pub(super) fn in_inbox(&self) -> bool {
        matches!(self.inbox.scope, Scope::Inbox { .. })
    }

    pub(super) fn inbox_rows(&self, cx: &App) -> [(Shelf, Vec<Entry>); Shelf::ALL.len()] {
        let mut shelves = Shelf::ALL.map(|shelf| (shelf, Vec::new()));
        for (project, space) in self.spaces.iter().enumerate() {
            for row in space.rows(cx) {
                let mut listed = matches!(row, Row::Group(_));
                let mut asked = None;
                let mut used = 0;
                let mut pinned = false;
                let mut working = false;
                let mut snoozed = true;
                let mut settled = true;
                for &i in row.members() {
                    space.threads[i].read(cx).with_summary(|chat| {
                        listed |= !chat.vacant && chat.visibility != Visibility::Archived;
                        used = used.max(chat.used_ms);
                        pinned |= chat.pinned;
                        working |= chat.at_work;
                        snoozed &= chat.visibility.snoozed();
                        settled &= chat.settled;
                        if chat.needs_attention {
                            let since = chat.asked_ms.unwrap_or(chat.used_ms);
                            asked = Some(asked.map_or(since, |at: u64| at.min(since)));
                        }
                    });
                }
                if !listed {
                    continue;
                }
                let shelf = if asked.is_some() {
                    Shelf::Attention
                } else if snoozed {
                    Shelf::Snoozed
                } else if settled {
                    Shelf::Settled
                } else if pinned {
                    Shelf::Pinned
                } else if working && matches!(row, Row::Thread(_)) {
                    Shelf::Working
                } else {
                    Shelf::Active
                };
                // Oldest outstanding question first, most recent activity elsewhere.
                let order = asked.unwrap_or(u64::MAX - used);
                let id = space.threads[row.first()].read(cx).id();
                let key = (order, &space.project.root, id);
                shelves[shelf as usize]
                    .1
                    .push((key, Entry { project, row }));
            }
        }
        shelves.map(|(shelf, mut rows)| {
            // A tie must survive switching projects, reloading and late archive replies.
            rows.sort_unstable_by_key(|(key, _)| *key);
            (shelf, rows.into_iter().map(|(_, entry)| entry).collect())
        })
    }

    pub(super) fn inbox_threads(&self, cx: &App) -> Vec<Entity<Chat>> {
        let mut threads = Vec::new();
        for (shelf, rows) in self.inbox_rows(cx) {
            if matches!(shelf, Shelf::Snoozed | Shelf::Settled) {
                continue;
            }
            for entry in rows {
                let space = &self.spaces[entry.project];
                if shelf == Shelf::Working
                    && !self.inbox.show_working
                    && (self.active != entry.project
                        || !entry.row.members().contains(&space.selected))
                {
                    continue;
                }
                threads.extend(
                    entry
                        .row
                        .members()
                        .iter()
                        .map(|&i| space.threads[i].clone()),
                );
            }
        }
        threads
    }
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
        if chat.visibility == Visibility::Archived {
            return None;
        }
        if chat.needs_attention {
            return Some(Self::Question);
        }
        if chat.settled || chat.vacant {
            return None;
        }
        match chat.state {
            State::Failed | State::Error | State::CutOff => Some(Self::Failure),
            State::Saving => Some(Self::Running),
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
struct AttentionRow {
    space: usize,
    thread: usize,
    kind: Kind,
}

impl AttentionRow {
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
        self.inbox.scope = match self.inbox.scope {
            Scope::Inbox { filtered: true }
                if self.spaces[self.active].origin == super::Origin::Project =>
            {
                Scope::Project
            }
            Scope::Inbox { .. } => Scope::All,
            scope => Scope::Inbox {
                filtered: scope == Scope::Project,
            },
        };
        self.slide = None;
        if !self.in_inbox() {
            self.spaces[self.active].reveal = true;
        }
        if matches!(self.spaces[self.active].page, Page::Board(_)) {
            self.show(Page::Chat, window, cx);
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
            if !chat.with_summary(|s| s.open() && Kind::of(&s).is_some_and(Kind::can_snooze)) {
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
    fn attention_rows(&self, cx: &App) -> (Vec<AttentionRow>, usize) {
        let mut rows = Vec::new();
        let mut snoozed = 0;
        for (space, home) in self.spaces.iter().enumerate() {
            for (thread, entity) in home.threads.iter().enumerate() {
                let chat = entity.read(cx);
                let id = chat.id();
                chat.with_summary(|summary| {
                    if summary.visibility.snoozed() && !summary.needs_attention {
                        return;
                    }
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
                        AttentionRow {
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

    pub(super) fn attention_threads(&self, cx: &App) -> Vec<Entity<Chat>> {
        let (rows, _) = self.attention_rows(cx);
        rows.iter().map(|row| row.chat(self).clone()).collect()
    }

    /// Next Needs You cycles through questions, then unread news, then reviews.
    /// Looking inside the snoozed section doesn't put its replies back in the queue.
    pub(super) fn next_inbox_waiting(&self, cx: &App) -> Option<Entity<Chat>> {
        let (rows, _) = self.attention_rows(cx);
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

    pub(super) fn attention_list(&mut self, cx: &mut Context<Self>) -> Div {
        let (rows, snoozed) = self.attention_rows(cx);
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
                .attention_scroll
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
                            .attention_scroll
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
        .track_scroll(&self.inbox.attention_scroll)
        .size_full();
        list.child(div().flex_1().min_h_0().overflow_hidden().child(items))
    }

    fn inbox_row(&self, row: &AttentionRow, name: String, cx: &Context<Self>) -> Div {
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
