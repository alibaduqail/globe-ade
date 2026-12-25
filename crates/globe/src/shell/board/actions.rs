//! Controls attached to an individual post. Every action carries its entry number.
use super::{
    Place,
    channel::{Channel, Go},
    post::{author, picture},
    rows::{Line, Row, in_chat},
};
use crate::{
    glyph,
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_core::readable::visible;
use globe_engine::board::{By, Fact, Post, REACTIONS};
use gpui::{prelude::*, *};

#[derive(Default)]
pub(super) struct Actions {
    pub reply: Option<u64>,
    pub pins: bool,
    pub(super) reactions: Option<u64>,
    marked: Option<u64>,
    pub row_hover: Option<u64>,
    pub bar_hover: Option<u64>,
}

impl Channel {
    pub(super) fn go_to_post(&mut self, seq: u64, cx: &mut Context<Self>) {
        if let Some(at) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Post(line) if line.seq == seq))
        {
            self.list.scroll_to_reveal_item(at);
            self.actions.marked = Some(seq);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                this.update(cx, |this, cx| {
                    if this.actions.marked == Some(seq) {
                        this.actions.marked = None;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        } else if let Some(post) = self.board.read(cx).state().and_then(|s| s.posts.get(&seq)) {
            let place = match self.place {
                Place::Main => post.task.map_or(Place::Main, Place::Task),
                Place::Task(_) if in_chat(post) => Place::Main,
                Place::Task(_) => post.task.map_or(Place::Main, Place::Task),
            };
            if place != self.place {
                cx.emit(Go::Post(place, seq));
            }
        }
        self.actions.pins = false;
        cx.notify();
    }

    pub(super) fn marked(&self, seq: u64) -> bool {
        self.actions.marked == Some(seq)
    }

    pub(super) fn reply_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let seq = self.actions.reply?;
        let board = self.board.read(cx);
        let post = board.state()?.posts.get(&seq)?;
        Some(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .text_size(ui::pt(13.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("Replying to {}", author(board, post))),
                )
                .child(
                    button("cancel-board-reply", "Cancel reply")
                        .icon(glyph::CLOSE)
                        .small()
                        .quiet()
                        .acts_on(Serial(seq as usize))
                        .on_click(cx.listener(|this, seq: &Serial, window, cx| {
                            if this.actions.reply == Some(seq.0 as u64) {
                                this.actions.reply = None;
                                this.focus(window, cx);
                                cx.notify();
                            }
                        })),
                ),
        )
    }

    pub(super) fn quote(&self, reply: (u64, bool), cx: &mut Context<Self>) -> Div {
        let (seq, removed) = reply;
        let board = self.board.read(cx);
        let post = board.state().and_then(|state| state.posts.get(&seq));
        let preview = if removed {
            "Post removed".to_owned()
        } else {
            post.map(summary).unwrap_or_default()
        };
        div()
            .flex()
            .items_center()
            .pl(ui::pt(19.))
            .gap(ui::pt(5.))
            .child(
                div()
                    .w(ui::pt(28.))
                    .h(ui::pt(11.))
                    .border_l_2()
                    .border_t_2()
                    .border_color(ui::FAINT)
                    .rounded_tl(px(7.))
                    .flex_shrink_0(),
            )
            .child(
                button(format!("board-quote-{seq}"), format!("Go to post {seq}"))
                    .quiet()
                    .small()
                    .justify_start()
                    .gap(ui::pt(6.))
                    .min_w_0()
                    .flex_shrink_1()
                    .text_color(ui::MUTED)
                    .children(post.map(|post| picture(board, post, 16., false)))
                    .children(post.map(|post| div().flex_shrink_0().child(author(board, post))))
                    .child(div().min_w_0().truncate().child(preview))
                    .acts_on(Serial(seq as usize))
                    .on_click(
                        cx.listener(|this, seq: &Serial, _, cx| this.go_to_post(seq.0 as u64, cx)),
                    ),
            )
    }

    pub(super) fn pin_button(&self, cx: &mut Context<Self>) -> Div {
        let has = self.board.read(cx).state().is_some_and(|s| {
            s.posts
                .values()
                .any(|post| post.marks.pinned && !post.removed)
        });
        div()
            .relative()
            .flex_shrink_0()
            .child(
                button("board-pins", "Pinned posts")
                    .icon(glyph::PIN)
                    .small()
                    .quiet()
                    .selected(self.actions.pins)
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.actions.pins = !this.actions.pins;
                        cx.notify();
                    })),
            )
            .when(has, |s| {
                s.child(
                    div()
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .size(px(5.))
                        .rounded_full()
                        .bg(ui::WARNING),
                )
            })
    }

    pub(super) fn pin_list(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.actions.pins {
            return None;
        }
        let board = self.board.read(cx);
        let mut pins = div()
            .id("board-pin-list")
            .max_h(ui::pt(168.))
            .overflow_y_scroll()
            .p(ui::pt(8.))
            .bg(ui::RAISED)
            .border_b_1()
            .border_color(ui::BORDER)
            .flex()
            .flex_col()
            .gap(px(4.))
            .child("Pinned posts");
        let entries: Vec<_> = board
            .state()
            .into_iter()
            .flat_map(|state| state.posts.iter().rev())
            .filter_map(|(&seq, post)| (post.marks.pinned && !post.removed).then_some(seq))
            .collect();
        for seq in entries {
            pins = pins.child(self.quote((seq, false), cx));
        }
        Some(pins)
    }

    pub(super) fn marks(&self, line: &Line, cx: &mut Context<Self>) -> Div {
        let seq = line.seq;
        let mut marks = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .pt(px(4.));
        if !line.seen.is_empty() {
            let names = line
                .seen
                .iter()
                .map(|agent| self.board.read(cx).label(*agent))
                .collect::<Vec<_>>()
                .join(", ");
            marks = marks.child(
                div()
                    .id(("board-seen", seq))
                    .tooltip(ui::Tip::view(format!("Seen by {names}")))
                    .aria_label(format!("Seen by {names}"))
                    .h(ui::pt(21.))
                    .px(ui::pt(8.))
                    .rounded(px(8.))
                    .bg(ui::HOVER)
                    .flex()
                    .items_center()
                    .text_size(ui::pt(13.))
                    .child(format!("👀 {}", line.seen.len())),
            );
        }
        for emoji in &line.reactions {
            marks = marks.child(self.reaction(seq, emoji, true, cx));
        }
        marks
            .child(self.react_button(seq, false, cx).h(ui::pt(21.)))
            .when(self.actions.reactions == Some(seq), |marks| {
                marks.children(
                    REACTIONS
                        .iter()
                        .map(|emoji| self.reaction(seq, emoji, line.reactions.contains(emoji), cx)),
                )
            })
    }

    fn reaction(
        &self,
        seq: u64,
        emoji: &'static str,
        on: bool,
        cx: &mut Context<Self>,
    ) -> ui::Button {
        let name = if on {
            format!("Remove reaction {emoji}")
        } else {
            format!("React {emoji}")
        };
        let label = if on {
            format!("{emoji} 1")
        } else {
            emoji.to_owned()
        };
        button(format!("board-reaction-{seq}-{emoji}"), label)
            .small()
            .h(ui::pt(21.))
            .name(name)
            .selected(on)
            .acts_on((
                Serial(seq as usize),
                (SharedString::from(emoji), Serial(usize::from(on))),
            ))
            .on_click(cx.listener(
                move |this, (seq, _): &(Serial, (SharedString, Serial)), _, cx| {
                    this.act_on_post(
                        Fact::Reacted {
                            post: seq.0 as u64,
                            emoji: emoji.into(),
                            on: !on,
                        },
                        cx,
                    );
                    this.actions.reactions = None;
                    cx.notify();
                },
            ))
    }

    fn react_button(&self, seq: u64, bar: bool, cx: &mut Context<Self>) -> ui::Button {
        button(
            if bar {
                format!("board-bar-react-{seq}")
            } else {
                format!("board-react-{seq}")
            },
            "Add reaction",
        )
        .small()
        .icon(glyph::REACT)
        .acts_on(Serial(seq as usize))
        .on_click(cx.listener(|this, seq: &Serial, _, cx| {
            let seq = Some(seq.0 as u64);
            this.actions.reactions = if this.actions.reactions == seq {
                None
            } else {
                seq
            };
            cx.notify();
        }))
    }

    pub(super) fn post_bar(&self, line: &Line, post: &Post, cx: &mut Context<Self>) -> Div {
        let seq = line.seq;
        let pin = !line.pinned;
        let text = post.fact.words().unwrap_or_default().to_owned();
        div()
            .flex()
            .gap(px(4.))
            .p(px(3.))
            .rounded(px(9.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::RAISED)
            .child(self.react_button(seq, true, cx).quiet())
            .child(
                button(format!("board-reply-{seq}"), "Reply")
                    .small()
                    .quiet()
                    .icon(glyph::REPLY)
                    .acts_on(Serial(seq as usize))
                    .on_click(cx.listener(|this, seq: &Serial, window, cx| {
                        this.actions.reply = Some(seq.0 as u64);
                        this.focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                button(format!("board-copy-{seq}"), "Copy text")
                    .small()
                    .quiet()
                    .icon(glyph::COPY)
                    .acts_on(Serial(seq as usize))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    }),
            )
            .child(
                button(
                    format!("board-pin-{seq}"),
                    if pin { "Pin post" } else { "Unpin post" },
                )
                .small()
                .quiet()
                .icon(glyph::PIN)
                .selected(!pin)
                .acts_on((Serial(seq as usize), Serial(usize::from(pin))))
                .on_click(cx.listener(
                    move |this, (seq, _): &(Serial, Serial), _, cx| {
                        this.act_on_post(
                            Fact::Pinned {
                                post: seq.0 as u64,
                                on: pin,
                            },
                            cx,
                        );
                    },
                )),
            )
            .when(post.by == By::User, |bar| {
                bar.child(
                    button(format!("board-remove-{seq}"), "Remove post")
                        .small()
                        .quiet()
                        .icon(glyph::CLOSE)
                        .acts_on(Serial(seq as usize))
                        .on_click(cx.listener(|this, seq: &Serial, _, cx| {
                            this.act_on_post(Fact::Removed { post: seq.0 as u64 }, cx);
                        })),
                )
            })
    }

    fn act_on_post(&self, fact: Fact, cx: &mut Context<Self>) {
        self.board.update(cx, |board, cx| board.act(fact, cx));
    }
}

fn summary(post: &Post) -> String {
    let text = post.fact.words().unwrap_or_default();
    text.lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| visible(line).chars().take(200).collect())
        .unwrap_or_default()
}
