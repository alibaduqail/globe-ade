//! Archived threads stay in their project. Only this list offers to restore them.
use super::Shell;
use crate::{
    chat::Chat,
    glyph,
    history::Visibility,
    search::{self, Key},
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use std::cmp::Reverse;

pub(super) struct Archive {
    search: Entity<InputState>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

impl Shell {
    pub(super) fn open_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter archived threads"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(archive) = &mut this.archive
            {
                archive.cursor = 0;
                archive.scroll.scroll_to_item(0, ScrollStrategy::Nearest);
                cx.notify();
            }
        })
        .detach();
        search.focus_handle(cx).focus(window, cx);
        self.archive = Some(Archive {
            search,
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
        });
    }

    fn step_archive(&mut self, count: usize, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if let Some(archive) = &mut self.archive
            && count > 0
        {
            archive.cursor = (archive.cursor + if forward { 1 } else { count - 1 }) % count;
            archive
                .scroll
                .scroll_to_item(archive.cursor, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn unarchive(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let threads = self.spaces.iter().flat_map(|space| &space.threads);
        if let Some(thread) = threads.into_iter().find(|t| t.entity_id() == id).cloned()
            && thread.read(cx).summary().visibility == Visibility::Archived
            && thread.update(cx, |chat, cx| chat.restore(cx))
        {
            self.open_thread(&thread, window, cx);
        }
    }

    pub(super) fn archive_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(archive) = &self.archive else {
            return div();
        };
        let query = Key::new(&archive.search.read(cx).value());
        let mut entries = Vec::new();
        for space in &self.spaces {
            let name = space.project.name();
            let project = Key::new(&name);
            for thread in &space.threads {
                thread.read(cx).with_summary(|chat| {
                    if chat.visibility != Visibility::Archived {
                        return;
                    }
                    if !query.is_empty()
                        && !search::matches(
                            &query,
                            &[
                                &project,
                                &Key::new(&chat.title),
                                &Key::new(chat.branch.as_deref().unwrap_or_default()),
                            ],
                        )
                    {
                        return;
                    }
                    entries.push((Reverse(chat.used_ms), name.clone(), thread.clone()));
                });
            }
        }
        entries.sort_by_key(|entry| entry.0);
        let count = entries.len();
        let cursor = archive.cursor.min(count.saturating_sub(1));
        let chosen = entries.get(cursor).map(|entry| entry.2.entity_id());
        let search = div()
            .debug_selector(|| "archive-search".into())
            .capture_action(
                cx.listener(move |this, _: &MoveDown, _, cx| this.step_archive(count, true, cx)),
            )
            .capture_action(
                cx.listener(move |this, _: &MoveUp, _, cx| this.step_archive(count, false, cx)),
            )
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close_settings(window, cx);
            }))
            .capture_action(cx.listener(move |this, _: &Enter, window, cx| {
                cx.stop_propagation();
                if let Some(id) = chosen {
                    this.unarchive(id, window, cx);
                }
            }))
            .child(
                Input::new(&archive.search)
                    .cleanable(true)
                    .prefix(glyph::SEARCH.draw(px(14.), ui::MUTED))
                    .aria_label("Filter archived threads"),
            );
        let panel = div()
            .w_full().flex_1().min_h_0().flex().flex_col().gap(px(12.))
            .child(search)
            .child(div().text_size(ui::pt(13.)).text_color(ui::MUTED)
                .child("Archived threads keep their files and drafts. Use the arrows and Enter to unarchive and open a thread."));
        if count == 0 {
            return panel.child(
                div()
                    .debug_selector(|| "archive-empty".into())
                    .text_color(ui::MUTED)
                    .child(if query.is_empty() {
                        "No archived threads."
                    } else {
                        "No matching threads."
                    }),
            );
        }
        let shell = cx.entity();
        let rows = uniform_list("archive-list", count, move |range, _, cx| {
            shell.update(cx, |_, cx| {
                range
                    .map(|i| {
                        let (_, project, thread) = &entries[i];
                        archive_row(i, i == cursor, project, thread, cx)
                    })
                    .collect()
            })
        })
        .track_scroll(&archive.scroll)
        .size_full();
        panel.child(div().flex_1().min_h_0().child(rows))
    }
}

fn archive_row(
    index: usize,
    selected: bool,
    project: &str,
    thread: &Entity<Chat>,
    cx: &Context<Shell>,
) -> Div {
    let id = thread.entity_id();
    let chat = thread.read(cx).summary();
    let mut detail = project.to_owned();
    if let Some(branch) = chat.branch {
        detail.push_str(" · ");
        detail.push_str(&branch);
    }
    if chat.settled {
        detail.push_str(" · Settled");
    }
    div()
        .debug_selector(move || format!("archive-row-{index}"))
        .flex()
        .items_center()
        .gap(px(12.))
        .h(ui::pt(64.))
        .px(px(12.))
        .rounded(px(8.))
        .when(selected, |row| row.bg(ui::HOVER))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .truncate()
                        .text_size(ui::pt(14.))
                        .text_color(ui::STRONG)
                        .child(chat.title.to_string()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(ui::pt(12.))
                        .text_color(ui::MUTED)
                        .child(detail),
                ),
        )
        .child(
            button(("unarchive", index), "Unarchive")
                .name(format!("Unarchive and open {} in {project}", chat.title))
                .acts_on(id)
                .on_click(cx.listener(|this, id, window, cx| this.unarchive(*id, window, cx))),
        )
}
