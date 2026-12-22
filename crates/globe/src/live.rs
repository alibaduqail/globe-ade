mod chunks;

use crate::{accounts::Provider, history::Source};
use chunks::Chunks;
use globe_core::session::{
    BlockId, BlockState, Item, ItemContent, Outcome, Session, ToolInput, TurnState,
};
use gpui::{prelude::*, *};
use gpui_component::text::{TextView, TextViewState};
use std::collections::BTreeMap;

pub(crate) struct Live {
    list: ListState,
    sections: Vec<Section>,
    finished_turns: usize,
    finished_sections: usize,
    /// The text of the last row, when the last frame showed one.
    tail: Option<WeakEntity<TextViewState>>,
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
    author: Option<(Provider, SharedString)>,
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
            author: None,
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

    fn update_item(&mut self, item: &Item) -> Option<usize> {
        let has_result = matches!(&item.content, ItemContent::ToolCall(t) if t.result.is_some());
        let version = (item.state, has_result);
        if item.state != BlockState::Streaming && self.version == Some(version) {
            return None;
        }
        let first_changed_row = if self.version == Some(version) {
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
        Some(first_changed_row)
    }
}

impl Live {
    pub(crate) fn new(_: &mut Context<Self>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(90.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            list,
            sections: Vec::new(),
            finished_turns: 0,
            finished_sections: 0,
            tail: None,
        }
    }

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

    pub(crate) fn sync(
        &mut self,
        session: &Session,
        sources: &BTreeMap<usize, Source>,
        cx: &mut Context<Self>,
    ) {
        let old = self.list.item_count();
        let mut first_changed_row = old;
        let mut next = self.finished_sections;
        for (i, turn) in session.turns().iter().enumerate().skip(self.finished_turns) {
            if let Some(prompt) = &turn.prompt {
                let section = self.section(&mut next, Key::Prompt(i));
                if section.body.parts.is_empty() {
                    section.body = Chunks::plain(prompt);
                }
            }
            if !turn.items.is_empty() {
                let author = self.section(&mut next, Key::Author(i));
                if author.author.is_none()
                    && let Some(source) = sources.get(&i)
                {
                    let provider = source.model.provider;
                    let label = if source.resolved.is_empty() {
                        source.model.label()
                    } else {
                        format!("{} · {}", provider.name(), source.resolved)
                    };
                    author.author = Some((provider, label.into()));
                }
            }
            for item in &turn.items {
                if let Some(row) = self
                    .section(&mut next, Key::Item(item.block))
                    .update_item(item)
                {
                    first_changed_row = first_changed_row.min(row);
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
                if i == self.finished_turns {
                    self.finished_turns += 1;
                    self.finished_sections = next;
                }
            }
        }
        self.sections.truncate(next);
        let count = self.sections.last().map_or(0, Section::end);
        let common = count.min(old);
        if count != old {
            self.list.splice(common..old, count - common);
        }
        if first_changed_row < common {
            self.list.remeasure_items(first_changed_row..common);
        }
        cx.notify();
    }

    /// Adds streamed text to the reply at the end without drawing a frame. Its
    /// text view asks for one when it has parsed the text, so an earlier frame
    /// would show nothing new. Returns false when this needs a full [`Self::sync`].
    pub(crate) fn stream(
        &mut self,
        session: &Session,
        block: BlockId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((text, section)) = session
            .turns()
            .last()
            .and_then(|turn| turn.items.last())
            .filter(|item| item.block == block && item.state == BlockState::Streaming)
            .and_then(|item| match &item.content {
                ItemContent::Text(text) => Some(text),
                _ => None,
            })
            .zip(self.sections.last_mut().filter(|section| {
                section.key == Key::Item(block)
                    && section.version == Some((BlockState::Streaming, false))
            }))
        else {
            return false;
        };
        let Some(row) = section
            .end()
            .checked_sub(1)
            .filter(|&row| row >= section.start)
        else {
            return false;
        };
        section.body.extend(text, true);
        self.list.remeasure_items(row..row + 1);
        if section.end() != row + 1 {
            return false;
        }
        if let Some(part) = section.body.parts.last()
            && let Some(tail) = self.tail.as_ref().and_then(WeakEntity::upgrade)
        {
            tail.update(cx, |tail, cx| tail.set_text(part, cx));
        }
        true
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

    fn row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
            Key::Author(_) => {
                let (provider, label) = section
                    .author
                    .clone()
                    .unwrap_or((Provider::Claude, "Claude Code".into()));
                row.pt(px(20.))
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        div()
                            .text_size(px(20.))
                            .text_color(rgb(if provider == Provider::Claude {
                                0xffa678
                            } else {
                                0x83d3be
                            }))
                            .child(if provider == Provider::Claude {
                                "✳"
                            } else {
                                "◇"
                            }),
                    )
                    .child(div().min_w_0().truncate().child(label))
            }
            Key::Notice(_) => row
                .pt(px(12.))
                .text_size(px(13.))
                .text_color(rgb(0xffbf9f))
                .child(section.body.parts[part].clone()),
            Key::Item(_) => match &section.details {
                Some(details) if part == 0 => row
                    .pt(px(9.))
                    .child(details.header(section_ix, cx.entity())),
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
                None => {
                    let text = &section.body.parts[part];
                    let state = window.use_keyed_state(("live-body", index), cx, |_, cx| {
                        TextViewState::markdown(text, cx)
                    });
                    state.update(cx, |state, cx| state.set_text(text, cx));
                    if section_ix + 1 == self.sections.len() && index + 1 == section.end() {
                        self.tail = Some(state.downgrade());
                    }
                    row.debug_selector(|| "live-answer".into())
                        .pt(px(8.))
                        .child(
                            TextView::new(&state)
                                .link(|_, _| None)
                                .image_source(|_| ImageSource::from("disabled-image"))
                                .w_full(),
                        )
                }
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
        self.tail = None;
        div()
            .debug_selector(|| "live-transcript".into())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                list(self.list.clone(), move |ix, window, cx| {
                    view.update(cx, |live, cx| live.row(ix, window, cx))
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
