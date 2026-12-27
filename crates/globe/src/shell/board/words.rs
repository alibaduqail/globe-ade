//! Post Markdown, with board mentions and task links as selectable inline text.
use super::{
    Board, Place,
    channel::{Channel, Go},
};
use crate::{
    live::{
        links::Target,
        shown::{Shown, Side},
    },
    press::Serial,
    ui::{self, button},
};
use globe_core::readable::visible;
use globe_engine::board::{Agent, Fact, Post, TaskId, TaskState, Whom};
use gpui::{prelude::*, *};
use gpui_component::text::{
    InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext,
    MarkdownPlugin, SelectionFormat, TextView, TextViewState, markdown_ast::Node,
};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Inline {
    Mention(SharedString),
    Task(TaskId),
    Web {
        label: SharedString,
        address: SharedString,
        clear: bool,
    },
}

struct PostWords {
    // One marker namespace per text view. A post can't supply an inline control
    // of its own by writing an image that resembles our marker.
    marker: String,
    inline: Vec<Inline>,
    channel: Option<WeakEntity<Channel>>,
}

impl MarkdownPlugin for PostWords {
    fn name(&self) -> &str {
        "globe-board"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let inline = match node {
            Node::Image(image) => {
                let index = image
                    .url
                    .strip_prefix(&self.marker)?
                    .parse::<usize>()
                    .ok()?;
                self.inline.get(index)?.clone()
            }
            Node::Link(link) => {
                let Target::Away(address) = Target::of(&link.url, Path::new(""))? else {
                    return None;
                };
                let label = link
                    .children
                    .iter()
                    .map(ToString::to_string)
                    .collect::<String>();
                let clear =
                    Shown::new(cx.source().to_owned().into(), Path::new("")).is_clear(&address);
                Inline::Web {
                    label: label.into(),
                    address,
                    clear,
                }
            }
            _ => return None,
        };
        let words = match &inline {
            Inline::Mention(words) | Inline::Web { label: words, .. } => words.clone(),
            Inline::Task(id) => format!("T{id}").into(),
        };
        Some(
            MarkdownNode::new(self.name(), inline)
                .text(words.clone())
                .markdown(words),
        )
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        _: &InlineRenderContext,
        _: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        let label = node.as_text().to_owned();
        let text = || {
            div()
                .text_size(ui::pt(15.))
                .line_height(ui::pt(21.))
                .child(label.clone())
        };
        let at = node.source_range().map_or(0, |range| range.start);
        let element = match node.data::<Inline>()? {
            Inline::Mention(_) => text()
                .px(px(3.))
                .rounded(px(4.))
                .bg(ui::BOARD_PILL)
                .text_color(ui::BOARD_NAME)
                .into_any_element(),
            Inline::Task(id) => {
                let Some(channel) = self.channel.clone() else {
                    return Some(InlineElement::new(text().text_color(ui::LINK)));
                };
                button(("board-inline-task", at), label)
                    .quiet()
                    .small()
                    .h(ui::pt(21.))
                    .px(px(0.))
                    .text_size(ui::pt(15.))
                    .text_color(ui::LINK)
                    .acts_on(Serial(id.0 as usize))
                    .on_click(move |id, _, cx| {
                        let _ = channel.update(cx, |_, cx| {
                            cx.emit(Go::To(Place::Task(TaskId(id.0 as u64))))
                        });
                    })
                    .into_any_element()
            }
            Inline::Web { address, clear, .. } => {
                let clear = *clear;
                button(("board-inline-web", at), label)
                    .quiet()
                    .small()
                    .h(ui::pt(21.))
                    .px(px(0.))
                    .text_size(ui::pt(15.))
                    .text_color(ui::LINK)
                    .tip(address.clone())
                    .acts_on((address.clone(), Serial(usize::from(clear))))
                    .on_click(move |(address, _), window, cx| {
                        if clear {
                            cx.open_url(address);
                            return;
                        }
                        let address = address.clone();
                        let choice = window.prompt(
                            PromptLevel::Warning,
                            "Check where this link goes before you open it:",
                            Some(&address),
                            &["Open link", "Cancel"],
                            cx,
                        );
                        cx.spawn(async move |cx| {
                            if choice.await == Ok(0) {
                                cx.update(|cx| cx.open_url(&address));
                            }
                        })
                        .detach();
                    })
                    .into_any_element()
            }
        };
        Some(InlineElement::new(element))
    }
}

pub(super) struct Words<'a> {
    pub board: &'a Entity<Board>,
    pub seq: u64,
    pub entry: &'a Post,
    pub prefix: bool,
    pub channel: Option<WeakEntity<Channel>>,
}

impl Words<'_> {
    pub(super) fn block(
        &self,
        key: (SharedString, usize),
        words: SharedString,
        code: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> TextView {
        let board = self.board.read(cx);
        let heading = (key.1 == 0 && self.prefix)
            .then(|| self.heading())
            .flatten()
            .map(|(task, caption, whom)| {
                (
                    task,
                    caption,
                    whom.map(|who| self.name(board, Whom::Agent(who))),
                )
            });
        let mentions: Vec<_> = board
            .state()
            .filter(|_| !code)
            .into_iter()
            .flat_map(|state| state.whom(self.seq, &words, board.user()))
            .map(|(range, whom)| (range, self.name(board, whom)))
            .collect();
        let mut hash = DefaultHasher::new();
        words.hash(&mut hash);
        heading.hash(&mut hash);
        mentions.hash(&mut hash);
        let id = (ElementId::from(key), format!("{:x}", hash.finish()));
        let channel = self.channel.clone();
        let prepared = window.use_keyed_state(id, cx, |_, cx| {
            let shown = Shown::new(words, Path::new(""));
            let mut inline = Vec::new();
            let mut source = String::new();
            let marker = format!("globe-board-{}-", uuid::Uuid::new_v4().simple());
            let add = |source: &mut String, items: &mut Vec<Inline>, item| {
                use std::fmt::Write as _;
                let _ = write!(source, "![board](<{marker}{}>)", items.len());
                items.push(item);
            };
            if let Some((task, caption, whom)) = heading {
                if let Some(whom) = whom {
                    add(&mut source, &mut inline, Inline::Mention(whom));
                    source.push(' ');
                }
                add(&mut source, &mut inline, Inline::Task(task));
                if let Some(caption) = caption {
                    source.push_str(&format!(" **{caption}:** "));
                } else {
                    source.push(' ');
                }
                if code {
                    source.push_str("\n\n");
                }
            }
            let mut rest = 0;
            for (range, name) in mentions {
                let start = shown.at(range.start, Side::After);
                let end = shown.at(range.end, Side::Before);
                if let Some(before) = shown.text.get(rest..start) {
                    source.push_str(before);
                    add(&mut source, &mut inline, Inline::Mention(name));
                    rest = end;
                }
            }
            source.push_str(shown.text.get(rest..).unwrap_or_default());
            let state = cx.new(|cx| TextViewState::markdown(&source, cx));
            let extensions = MarkdownExtensions::default()
                .raw_html(false)
                .plugin(PostWords {
                    marker,
                    inline,
                    channel,
                });
            (state, extensions)
        });
        let (state, extensions) = prepared.read(cx);
        TextView::new(state)
            .markdown_extensions(extensions.clone())
            .selection_format(SelectionFormat::Plain)
            .link(|_, _| None)
            .image_source(|_| ImageSource::Custom(std::sync::Arc::new(|_, _| None)))
            .w_full()
    }

    fn name(&self, board: &Board, whom: Whom) -> SharedString {
        let name = match whom {
            Whom::User => board.user().to_owned(),
            Whom::Agent(agent) => {
                if let Some(seat) = self.entry.seat.as_deref()
                    && self.entry.by == globe_engine::board::By::from(agent)
                    && let Some(state) = board.state()
                {
                    state.label(self.entry.by, seat)
                } else {
                    board.label(agent)
                }
            }
        };
        format!("@{}", visible(&name)).into()
    }

    fn heading(&self) -> Option<(TaskId, Option<&'static str>, Option<Agent>)> {
        let task = self.entry.task?;
        let (caption, who) = match &self.entry.fact {
            Fact::Assigned { .. } => (Some("assigned"), Some(Agent::Task(task))),
            Fact::Moved { to, .. } => match to {
                TaskState::Assigned => (Some("sent back"), Some(Agent::Task(task))),
                TaskState::Ready => (Some("ready"), Some(Agent::Main)),
                TaskState::Blocked => (Some("blocked"), Some(Agent::Main)),
                TaskState::Done => (Some("done"), Some(Agent::Task(task))),
                _ => (None, None),
            },
            Fact::Posted { .. } => (None, None),
            _ => return None,
        };
        Some((task, caption, who))
    }
}
