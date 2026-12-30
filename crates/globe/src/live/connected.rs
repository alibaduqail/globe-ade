//! A connected thread has no local checkout. Never resolve its links, images or
//! tools against this computer. Keep T3 message IDs and revision boundaries intact.
mod activity;
#[cfg(target_os = "macos")]
mod aloud;
mod find;

use super::{Body, reply_style, table_style};
#[cfg(target_os = "macos")]
use crate::shell::voice::read_aloud;
use crate::{chat::activity::Preferences, diff_find::Finder, ui};
use activity::{Entry, timeline};
use globe_core::readable::visible;
use gpui::{prelude::*, *};
#[cfg(target_os = "macos")]
use gpui_component::menu::ContextMenuExt;
use gpui_component::text::{RangeHighlight, TextView, TextViewState};
use std::{collections::HashSet, sync::Arc};
use t3_client::Thread;

struct Block {
    first: usize,
    entry: Entry,
    body: Body,
}

impl Block {
    fn new(first: usize, entry: Entry, mut body: Body) -> Self {
        if let Entry::Message(message) = &entry {
            body.extend(&message.text, message.role != "user");
        }
        Self { first, entry, body }
    }

    fn end(&self) -> usize {
        self.first + self.body.len().max(1)
    }
}

pub(crate) struct ConnectedTranscript {
    #[cfg(target_os = "macos")]
    reading_visible: Option<WeakEntity<read_aloud::Visible>>,
    list: ListState,
    blocks: Vec<Block>,
    expanded: HashSet<(String, String)>,
    groups: HashSet<(String, String)>,
    finder: Option<Entity<Finder>>,
    reindex: Option<Task<()>>,
}

impl EventEmitter<()> for ConnectedTranscript {}

impl Default for ConnectedTranscript {
    fn default() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            reading_visible: None,
            list: ListState::new(0, ListAlignment::Top, px(100.)),
            blocks: Vec::new(),
            expanded: HashSet::new(),
            groups: HashSet::new(),
            finder: None,
            reindex: None,
        }
    }
}

impl ConnectedTranscript {
    pub(crate) fn sync(&mut self, thread: &Thread, active: Option<&str>, cx: &mut Context<Self>) {
        let calls = Preferences::get(cx)
            .calls
            .for_display(self.finder.is_some());
        let entries = timeline(thread, active, calls, &self.groups);
        self.replace(&entries, cx);
    }

    fn replace(&mut self, entries: &[Entry], cx: &mut Context<Self>) {
        let (earlier, tail) = entries.split_at(entries.len().saturating_sub(self.blocks.len()));
        if !earlier.is_empty()
            && !self.blocks.is_empty()
            && tail
                .iter()
                .zip(&self.blocks)
                .all(|(entry, block)| entry.same(&block.entry))
        {
            self.prepend(earlier);
            self.reindex_soon(cx);
            cx.notify();
            return;
        }
        let same = self
            .blocks
            .iter()
            .zip(entries)
            .take_while(|(b, entry)| b.entry.same(entry))
            .count();
        if self.blocks.len() == same && entries.len() == same {
            return;
        }
        let at_end = self.list.is_scrolled_to_end().unwrap_or(true);
        let old = self.list.item_count();
        let mut first = self.blocks.get(same).map_or(old, |b| b.first);
        let mut changed = first;
        let mut tail = if self.blocks.len() > same {
            Some(self.blocks.swap_remove(same))
        } else {
            None
        };
        self.blocks.truncate(same);
        for entry in &entries[same..] {
            let body = match (tail.take(), entry.message()) {
                (Some(previous), Some(message))
                    if previous.entry.message().is_some_and(|old| {
                        old.id == message.id
                            && old.thread_id == message.thread_id
                            && old.role == message.role
                            && message.text.starts_with(&old.text)
                    }) =>
                {
                    // At most the final block of a streaming reply needs to be cut again.
                    changed = previous.end().saturating_sub(1);
                    previous.body
                }
                _ => Body::default(),
            };
            let block = Block::new(first, entry.clone(), body);
            first = block.end();
            self.blocks.push(block);
        }
        let changed = changed.min(old).min(first);
        self.list.splice(changed..old, first - changed);
        if at_end || old == 0 {
            self.list.scroll_to_end();
        }
        self.reindex_soon(cx);
        cx.notify();
    }

    fn prepend(&mut self, earlier: &[Entry]) {
        let mut first = 0;
        let mut blocks = Vec::with_capacity(earlier.len());
        for entry in earlier {
            let block = Block::new(first, entry.clone(), Body::default());
            first = block.end();
            blocks.push(block);
        }
        for block in &mut self.blocks {
            block.first += first;
        }
        self.blocks.splice(0..0, blocks);
        let mut top = self.list.logical_scroll_top();
        top.item_ix += first;
        self.list.splice(0..0, first);
        self.list.scroll_to(top);
    }

    fn row(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        crate::work::drew(crate::work::Part::MessageRow);
        let at = self.blocks.partition_point(|b| b.end() <= index);
        let Some(block) = self.blocks.get(at) else {
            return Empty.into_any_element();
        };
        let Entry::Message(message) = &block.entry else {
            return self.activity_row(index, &block.entry, window, cx);
        };
        let part = index - block.first;
        let first = part == 0;
        let last = index + 1 == block.end();
        let text = if block.body.len() == 0 {
            SharedString::from(if message.streaming {
                "Working…"
            } else if !message.attachments.is_empty() {
                ""
            } else {
                "No message text"
            })
        } else {
            block.body.part(part)
        };
        #[cfg(target_os = "macos")]
        let source = text.clone();
        let text = visible(&text);
        let user = message.role == "user";
        let state = window.use_keyed_state(("environment-text", index), cx, |_, cx| {
            TextViewState::markdown(&text, cx)
        });
        let found = self
            .finder
            .as_ref()
            .map(|finder| finder.read(cx).marks().row(at, part, &text, 0))
            .unwrap_or_default();
        #[cfg(target_os = "macos")]
        let reading = block.readable().map(|m| {
            read_aloud::Row::new(
                read_aloud::Reply::Linked(cx.weak_entity(), m.thread_id.clone(), m.id.clone()),
                &state,
                source,
                None,
                block.body.source_range(part),
                &self.reading_visible,
                cx,
            )
        });
        #[cfg(target_os = "macos")]
        let (found, reveal) = {
            let mut found = found;
            let mut reveal = None;
            if let Some(row) = &reading
                && let Some(word) = &row.mark
            {
                let word = row.linked_range(word.clone(), &text);
                reveal = row.following.then(|| word.clone());
                found.push((word, true));
            }
            (found, reveal)
        };
        #[cfg(not(target_os = "macos"))]
        let reveal: Option<std::ops::Range<usize>> = None;
        let old =
            window.use_keyed_state(("environment-marks", index), cx, |_, _| (Vec::new(), None));
        let highlights = (found, reveal);
        let changed = *old.read(cx) != highlights;
        state.update(cx, |state, cx| {
            state.set_text(&text, cx);
            #[cfg(target_os = "macos")]
            state.set_hit_testable(reading.as_ref().is_some_and(|r| r.active), cx);
            if !changed {
                return;
            }
            let rendered = state.rendered_text();
            let marks: Vec<_> = highlights
                .0
                .iter()
                .filter_map(|(range, current)| {
                    let place = rendered.range_for_source(range.clone())?;
                    Some(RangeHighlight::new(place, super::found_ground(*current)))
                })
                .collect();
            if let Some(place) = highlights
                .1
                .as_ref()
                .and_then(|word| rendered.range_for_source(word.clone()))
            {
                let _ = state.reveal_range(place, cx);
            }
            let _ = state.set_range_highlights(marks, cx);
        });
        if changed {
            old.update(cx, |old, _| *old = highlights);
        }
        let style = if block.body.len() > 0 && block.body.row(part).table {
            table_style()
        } else {
            reply_style()
        };
        let view = TextView::new(&state)
            .link(|_, _| None)
            .image_source(|_| {
                ImageSource::Custom(Arc::new(|_, _| {
                    Some(Err(ImageCacheError::Asset("Remote image".into())))
                }))
            })
            .style(style)
            .selectable(true);
        let mut body = div()
            .min_w_0()
            .max_w(ui::pt(super::COLUMN))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(5.));
        if first {
            let label = match message.role.as_str() {
                "user" => "You",
                "assistant" => "Assistant",
                _ => "Activity",
            };
            let message = message.clone();
            let actions = div()
                .id(("connected-message-actions", index))
                .flex()
                .items_center()
                .gap(px(4.));
            #[cfg(target_os = "macos")]
            let actions = actions.children(reading.as_ref().map(read_aloud::Row::button));
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(ui::MUTED)
                    .text_size(px(12.))
                    .child(label)
                    .child(
                        actions.child(
                            ui::button(("copy-connected", index), "Copy")
                                .small()
                                .quiet()
                                .tip("Copy original message")
                                .acts_on((message.thread_id.clone(), message.id.clone()))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        message.text.clone(),
                                    ));
                                }),
                        ),
                    ),
            );
        }
        if first && !message.attachments.is_empty() {
            body = body.child(div().flex().flex_wrap().gap(px(5.)).children(
                message.attachments.iter().take(100).map(|file| {
                    div()
                        .px(px(9.))
                        .py(px(5.))
                        .max_w_full()
                        .truncate()
                        .rounded(px(7.))
                        .text_size(px(12.))
                        .text_color(ui::MUTED)
                        .bg(ui::RAISED)
                        .child(format!(
                            "{} · {} bytes",
                            visible(&file.name),
                            file.size_bytes
                        ))
                }),
            ));
        }
        #[cfg(target_os = "macos")]
        let view = if let Some(r) = reading {
            r.decorate(div().w_full().child(view))
                .id(("read-connected", index))
                .context_menu(move |menu, _, cx| r.menu(menu, None, cx))
                .into_any_element()
        } else {
            view.into_any_element()
        };
        body = body.child(
            div()
                .w_full()
                .when(user, |s| {
                    s.bg(ui::BUBBLE).px(px(15.)).py(px(10.)).rounded(px(14.))
                })
                .child(view),
        );
        div()
            .debug_selector(move || {
                if user {
                    "connected-prompt".into()
                } else {
                    "connected-answer".into()
                }
            })
            .w_full()
            .flex()
            .justify_center()
            .px(px(28.))
            .pt(px(if first { 12. } else { 4. }))
            .pb(px(if last { 10. } else { 0. }))
            .child(body)
            .into_any_element()
    }
}

impl Render for ConnectedTranscript {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        {
            self.reading_visible = self.blocks.iter().find_map(|b| b.entry.message()).map(|m| {
                read_aloud::Visible::mount(
                    (
                        ElementId::from(("reading-thread", cx.entity_id())),
                        m.thread_id.clone(),
                    ),
                    _window,
                    cx,
                )
            });
        }
        let this = cx.entity();
        let messages = list(self.list.clone(), move |index, window, cx| {
            this.update(cx, |view, cx| view.row(index, window, cx))
        })
        .w_full()
        .flex_1()
        .min_h_0()
        .pb(px(18.));
        let transcript = div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.finder.clone())
            .child(messages);
        #[cfg(target_os = "macos")]
        if let Some(player) = read_aloud::player(cx.entity_id(), cx) {
            let owner = cx.entity_id();
            return transcript
                .child(player)
                .on_scroll(move |_, _, cx| read_aloud::scroll_away(owner, cx));
        }
        transcript
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnectedTranscript, Entry};
    use crate::work::{Part, count};
    use gpui::{ListOffset, Modifiers, TestAppContext, px, size};
    use std::sync::Arc;
    use t3_client::Message;

    fn message(i: usize, text: impl Into<String>) -> Entry {
        Entry::Message(Arc::new(Message {
            id: format!("m{i}"),
            thread_id: "t".into(),
            run_id: None,
            item: Default::default(),
            role: "assistant".into(),
            text: text.into(),
            streaming: false,
            attachments: vec![],
        }))
    }

    #[gpui::test]
    fn a_connected_reply_copies_its_markdown_without_drawing_the_whole_history(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::initialize);
        let (transcript, w) = cx.add_window_view(|_, _| ConnectedTranscript::default());
        w.simulate_resize(size(px(680.), px(380.)));
        let mut rows = (0..1000)
            .map(|i| message(i, "Earlier reply"))
            .collect::<Vec<_>>();
        let reply = "**First**\n\nSecond 🍊";
        rows.push(message(1000, reply));
        let drawn = count(Part::MessageRow, || {
            transcript.update(w, |view, cx| view.replace(&rows, cx));
            w.run_until_parked();
        });
        assert!((1..200).contains(&drawn), "{drawn} rows for one page");
        let copy = w.debug_bounds("copy-connected-1000").unwrap();
        w.simulate_click(copy.center(), Modifiers::default());
        w.run_until_parked();
        assert_eq!(
            w.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(reply)
        );
    }

    #[gpui::test]
    fn fetching_earlier_rows_keeps_the_same_visible_message(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        let (transcript, w) = cx.add_window_view(|_, _| ConnectedTranscript::default());
        w.simulate_resize(size(px(680.), px(380.)));
        let numbered = |i| message(i, format!("A visible message with index {i}"));
        let mut rows = (8..40).map(numbered).collect::<Vec<_>>();
        transcript.update(w, |view, cx| view.replace(&rows, cx));
        w.run_until_parked();
        let list = transcript.read_with(w, |view, _| view.list.clone());
        list.scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(3.),
        });
        w.run_until_parked();
        let anchor = list.logical_scroll_top();
        assert_eq!(anchor.item_ix, 5);
        rows.splice(0..0, (0..8).map(numbered));
        transcript.update(w, |view, cx| view.replace(&rows, cx));
        w.run_until_parked();
        let next = list.logical_scroll_top();
        assert_eq!(next.item_ix, anchor.item_ix + 8);
        assert_eq!(next.offset_in_item, anchor.offset_in_item);
    }
}
