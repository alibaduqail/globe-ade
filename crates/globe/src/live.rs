//! One virtual list per conversation. The session owns the facts. This view
//! keeps layout fragments, disclosure state and the user's reading position.
mod chunks;

use chunks::Chunks;
use globe_core::session::{
    BlockId, BlockState, Item, ItemContent, Outcome, Session, ToolInput, TurnState,
};
use gpui::{prelude::*, *};
use gpui_component::text::TextView;

pub(crate) struct Live {
    list: ListState,
    sections: Vec<Section>,
    // Finished turns form an immutable prefix. A queued prompt can still
    // move down the list as more blocks arrive in the preceding turn.
    finished: usize,
    prefix: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Prompt(usize),
    Author(usize),
    Item(BlockId),
    Notice(usize),
}

struct Section {
    key: Key,
    start: usize,
    body: Chunks,
    details: Option<Details>,
    // Completing the block and receiving its tool result are separate events.
    version: Option<(BlockState, bool)>,
}

struct Details {
    title: SharedString,
    expanded: bool,
    output: Option<Chunks>,
    error: bool,
}

impl Section {
    fn new(key: Key) -> Self {
        Self {
            key,
            start: 0,
            body: Chunks::default(),
            details: None,
            version: None,
        }
    }

    fn len(&self) -> usize {
        if let Some(d) = &self.details {
            if !d.expanded {
                return 1;
            }
            return 1 + self.body.parts.len() + d.output.as_ref().map_or(0, |o| o.parts.len());
        }
        if matches!(self.key, Key::Author(_)) {
            return 1;
        }
        self.body.parts.len()
    }

    fn end(&self) -> usize {
        self.start + self.len()
    }

    // Index of the first row whose cached height may have changed.
    fn update_item(&mut self, item: &Item) -> Option<usize> {
        let has_result = matches!(&item.content, ItemContent::ToolCall(t) if t.result.is_some());
        let version = (item.state, has_result);
        if item.state != BlockState::Streaming && self.version == Some(version) {
            return None;
        }
        let changed = if self.version == Some(version) {
            self.start + self.len().saturating_sub(1)
        } else {
            // The final block can correct any part of the streamed version.
            self.body = Chunks::default();
            self.start
        };
        self.version = Some(version);
        let expanded = self.details.as_ref().is_some_and(|d| d.expanded);
        self.details = match &item.content {
            ItemContent::Text(text) => {
                self.body.extend(text, true);
                None
            }
            ItemContent::Thinking(text) => {
                self.body.extend(text, false);
                Some(Details {
                    title: "Thinking".into(),
                    expanded,
                    output: None,
                    error: false,
                })
            }
            ItemContent::ToolCall(tool) => {
                match &tool.input {
                    ToolInput::Partial(text) => self.body.extend(text, false),
                    ToolInput::Complete(input) => {
                        self.body =
                            Chunks::plain(&serde_json::to_string_pretty(input).unwrap_or_default());
                    }
                }
                Some(Details {
                    title: tool.name.clone().into(),
                    expanded,
                    output: tool.result.as_ref().map(|r| Chunks::plain(&r.output)),
                    error: tool.result.as_ref().is_some_and(|r| r.is_error),
                })
            }
        };
        Some(changed)
    }
}

impl Live {
    pub(crate) fn new(_: &mut Context<Self>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(90.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            list,
            sections: Vec::new(),
            finished: 0,
            prefix: 0,
        }
    }

    // Reuse settled sections and any partial text already split into rows.
    fn section(&mut self, next: &mut usize, key: Key) -> &mut Section {
        let index = *next;
        *next += 1;
        if self.sections.get(index).is_none_or(|s| s.key != key) {
            self.sections.truncate(index);
            self.sections.push(Section::new(key));
        }
        self.sections[index].start = self.sections[..index].last().map_or(0, Section::end);
        &mut self.sections[index]
    }

    pub(crate) fn sync(&mut self, session: &Session, cx: &mut Context<Self>) {
        let old = self.list.item_count();
        let mut changed = old;
        let mut next = self.prefix;
        for (i, turn) in session.turns().iter().enumerate().skip(self.finished) {
            if let Some(prompt) = &turn.prompt {
                let section = self.section(&mut next, Key::Prompt(i));
                if section.body.parts.is_empty() {
                    section.body = Chunks::plain(prompt);
                }
            }
            if !turn.items.is_empty() {
                self.section(&mut next, Key::Author(i));
            }
            for item in &turn.items {
                if let Some(row) = self
                    .section(&mut next, Key::Item(item.block))
                    .update_item(item)
                {
                    changed = changed.min(row);
                }
            }
            if let TurnState::Finished(outcome) = &turn.state {
                let notice = match outcome {
                    Outcome::Completed if turn.items.is_empty() => Some("No reply".to_owned()),
                    Outcome::Completed => None,
                    Outcome::Failed { errors } if errors.is_empty() => {
                        Some("Turn failed".to_owned())
                    }
                    Outcome::Failed { errors } => Some(errors.join("\n")),
                    Outcome::Abandoned => {
                        Some("Session ended before the reply finished.".to_owned())
                    }
                    Outcome::Interrupted => Some("Stopped".to_owned()),
                };
                if let Some(text) = notice {
                    self.section(&mut next, Key::Notice(i)).body = Chunks::plain(&text);
                }
                if i == self.finished {
                    self.finished += 1;
                    self.prefix = next;
                }
            }
        }
        self.sections.truncate(next);
        let count = self.sections.last().map_or(0, Section::end);
        let common = count.min(old);
        if count != old {
            self.list.splice(common..old, count - common);
        }
        if changed < common {
            self.list.remeasure_items(changed..common);
        }
        cx.notify();
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        let section = &mut self.sections[index];
        let start = section.start + 1;
        let before = section.len() - 1;
        let Some(details) = &mut section.details else {
            return;
        };
        details.expanded = !details.expanded;
        let after = section.len() - 1;
        self.list.pause_following_tail();
        self.list.splice(start..start + before, after);
        let mut offset = start + after;
        for section in &mut self.sections[index + 1..] {
            section.start = offset;
            offset = section.end();
        }
        cx.notify();
    }

    fn row(&self, index: usize, view: Entity<Self>) -> AnyElement {
        let section_ix = self.sections.partition_point(|s| s.start <= index) - 1;
        let section = &self.sections[section_ix];
        let part = index - section.start;
        let row = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(740.))
            .text_size(px(15.))
            .line_height(px(24.))
            .text_color(rgb(0xe8e6f0));
        let content = match section.key {
            Key::Prompt(_) => row
                .items_end()
                .pt(px(if part == 0 { 26. } else { 2. }))
                .child(
                    div()
                        .max_w(relative(0.9))
                        .px(px(18.))
                        .py(px(12.))
                        .rounded(px(17.))
                        .rounded_br(px(5.))
                        .bg(rgb(0x393547))
                        .text_color(rgb(0xf7f5fd))
                        .child(section.body.parts[part].clone()),
                ),
            Key::Author(_) => row
                .pt(px(20.))
                .flex_row()
                .items_center()
                .gap(px(8.))
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    div()
                        .text_size(px(20.))
                        .text_color(rgb(0xffa678))
                        .child("✳"),
                )
                .child("Claude"),
            Key::Notice(_) => row
                .pt(px(12.))
                .text_size(px(13.))
                .text_color(rgb(0xffbf9f))
                .child(section.body.parts[part].clone()),
            Key::Item(_) => match &section.details {
                Some(details) if part == 0 => {
                    row.pt(px(9.)).child(details.header(section_ix, view))
                }
                Some(details) => {
                    let offset = part - 1;
                    let (label, text, error) = if let Some(text) = section.body.parts.get(offset) {
                        ("Input", text, false)
                    } else {
                        let output = details.output.as_ref().expect("output row");
                        (
                            "Output",
                            &output.parts[offset - section.body.parts.len()],
                            details.error,
                        )
                    };
                    row.child(
                        div()
                            .debug_selector(|| "live-detail".into())
                            .bg(rgb(0x141419))
                            .px(px(14.))
                            .py(px(6.))
                            .when(
                                details.output.is_some()
                                    && (offset == 0 || offset == section.body.parts.len()),
                                |el| {
                                    el.child(
                                        div()
                                            .text_color(rgb(0xaaa7b7))
                                            .text_size(px(12.))
                                            .child(label),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_size(px(13.))
                                    .line_height(px(20.))
                                    .when(error, |el| el.text_color(rgb(0xffafbc)))
                                    .child(text.clone()),
                            ),
                    )
                }
                None => row
                    .debug_selector(|| "live-answer".into())
                    .pt(px(8.))
                    .child(
                        // Agent content never resolves an image or activates a URL.
                        TextView::markdown(("live-body", index), section.body.parts[part].clone())
                            .link(|_, _| None)
                            .image_source(|_| ImageSource::from("disabled-image"))
                            .w_full(),
                    ),
            },
        };
        div()
            .flex()
            .justify_center()
            .w_full()
            .px(px(24.))
            .child(content)
            .into_any_element()
    }
}

impl Details {
    fn header(&self, index: usize, view: Entity<Live>) -> impl IntoElement {
        div()
            .id(("live-disclosure", index))
            .debug_selector(move || format!("live-disclosure-{index}"))
            .flex()
            .items_center()
            .gap(px(9.))
            .h(px(35.))
            .w_full()
            .px(px(12.))
            .rounded(px(8.))
            .bg(rgb(0x28282f))
            .hover(|s| s.bg(rgb(0x32323c)))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(rgb(0xc3c1cf))
            .child(
                div()
                    .w(px(10.))
                    .text_color(rgb(0xbaaef2))
                    .child(if self.expanded { "⌄" } else { "›" }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.title.clone()),
            )
            .when(self.output.is_some(), |el| {
                el.child(if self.error {
                    div().text_color(rgb(0xffafbc)).child("Failed")
                } else {
                    div().text_color(rgb(0x87dcbd)).child("✓")
                })
            })
            .on_click(move |_, _, cx| view.update(cx, |live, cx| live.toggle(index, cx)))
    }
}

impl Render for Live {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        div()
            .debug_selector(|| "live-transcript".into())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                list(self.list.clone(), move |ix, _, cx| {
                    view.read(cx).row(ix, view.clone())
                })
                .size_full()
                .pb(px(20.)),
            )
            .when(!self.list.is_following_tail(), |el| {
                el.child(
                    div()
                        .id("latest")
                        .debug_selector(|| "latest".into())
                        .absolute()
                        .right(px(18.))
                        .bottom(px(8.))
                        .rounded_full()
                        .px(px(12.))
                        .py(px(6.))
                        .bg(rgb(0x393547))
                        .hover(|s| s.bg(rgb(0x504961)))
                        .text_color(rgb(0xf7f5fd))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .child("↓  Latest")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.list.set_follow_mode(FollowMode::Tail);
                            cx.notify();
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests;
