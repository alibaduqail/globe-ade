//! How one row of a place looks. An agent's words stay under its name, in a box
//! that they can't draw outside of.
use super::{
    Board,
    channel::{Channel, Go, options},
    rows::{self, Row, Thread},
    words::Words,
};
use crate::{
    live::chunks::Body,
    logo, models,
    press::Serial,
    ui::{self, Shade, button},
};
use globe_core::readable::visible;
use globe_engine::board::{Agent, By, Fact, Post, Seat, TaskId, TaskState};
use gpui::{prelude::*, *};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use std::rc::Rc;

const AVATAR: f32 = 40.;
const GAP: f32 = 14.;
/// A longer post shows its start until the user asks for the rest.
const START_BYTES: usize = 2200;
const START_LINES: usize = 26;

/// Whether an agent is in a turn.
pub(super) fn dot(working: bool) -> Div {
    div()
        .size(px(8.))
        .flex_shrink_0()
        .rounded_full()
        .map(|dot| match working {
            true => dot.bg(ui::GOOD),
            false => dot.border_1().border_color(ui::FAINT),
        })
}

pub(super) fn state_color(state: TaskState) -> Shade {
    match state {
        TaskState::Assigned => ui::MUTED,
        TaskState::Working => ui::GOOD,
        TaskState::Ready => ui::WARNING,
        TaskState::Blocked => ui::DANGER,
        TaskState::Done | TaskState::Dropped => ui::FAINT,
    }
}

/// A filled dot is a task that somebody has to do something for, or is doing.
pub(super) fn state_dot(state: TaskState, working: bool) -> Div {
    let color = state_color(state);
    let filled = working || !matches!(state, TaskState::Assigned | TaskState::Dropped);
    let dot = div().size(px(8.)).flex_shrink_0().rounded_full();
    match filled {
        true => dot.bg(color),
        false => dot.border_1().border_color(color),
    }
}

/// The logo of an agent's provider and what the agent goes by, on one line.
pub(super) fn who(board: &Board, who: Agent) -> Div {
    let mark = board.seat(who).map(|seat| seat.model.provider);
    let cloud = board.cloud_seat(who);
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .children(mark.map(|provider| logo::mark(provider, px(12.))))
        .children(cloud.map(|seat| super::super::team::cloud::tile(seat.maker, px(12.))))
        .child(div().min_w_0().truncate().child(board.label(who)))
}

/// An agent shows the logo of its provider, and the user their first letter.
pub(super) fn picture(board: &Board, post: &Post, size: f32, badge: bool) -> Div {
    if let By::Task(id) = post.by
        && let Some(seat) = board.cloud_seat(Agent::Task(id))
    {
        let tile = super::super::team::cloud::tile(seat.maker, px(size));
        return badged(tile, &seat.name, &seat.title, size, badge);
    }
    let name = author(board, post);
    let seat = seat(board, post);
    avatar(&name, post.by, seat, size, badge)
}

fn seat<'a>(board: &'a Board, post: &'a Post) -> Option<&'a Seat> {
    post.seat.as_deref().or_else(|| {
        board.seat(match post.by {
            By::Main => Agent::Main,
            By::Task(id) => Agent::Task(id),
            _ => return None,
        })
    })
}

fn first_letter(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('?')
        .to_uppercase()
        .to_string()
}

/// A round logo. The badge tells apart the agents of one provider.
fn badged(tile: Div, handle: &str, title: &str, size: f32, badge: bool) -> Div {
    const COLORS: [u32; 6] = [0x246a4d, 0x9b461f, 0x3955a7, 0x85427d, 0x22666b, 0x9a3646];
    let color = handle.bytes().fold(0_usize, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as usize)
    });
    let title = if title.is_empty() { handle } else { title };
    tile.size(ui::pt(size))
        .rounded_full()
        .relative()
        .when(badge, |tile| {
            tile.child(
                div()
                    .absolute()
                    .right(px(-3.))
                    .bottom(px(-3.))
                    .size(ui::pt(19.))
                    .rounded_full()
                    .border_2()
                    .border_color(ui::CARD)
                    .bg(rgb(COLORS[color % COLORS.len()]))
                    .text_color(white())
                    .text_size(ui::pt(10.))
                    .font_weight(FontWeight::BOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(first_letter(title)),
            )
        })
}

fn avatar(name: &str, by: By, seat: Option<&Seat>, size: f32, badge: bool) -> Div {
    if let Some(seat) = seat {
        let tile = logo::sized_tile(seat.model.provider, px(size));
        return badged(tile, &seat.handle(), &seat.title, size, badge);
    }
    let color = match by {
        By::Globe => rgba(0xffffff1f),
        _ => rgb(0xe9e6f2),
    };
    let tile = div()
        .size(ui::pt(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(color)
        .text_color(rgb(0x1d1a26))
        .text_size(ui::pt(size * 0.425))
        .font_weight(FontWeight::BOLD);
    if by == By::Globe {
        return tile.child(
            svg()
                .data(include_bytes!("../../../../../assets/globe-mark.svg"))
                .size(ui::pt(size * 0.6))
                .text_color(rgb(0xe9e6f2)),
        );
    }
    tile.child(first_letter(name))
}

fn time(at_ms: u64, zone: &TimeZone) -> String {
    let at = Timestamp::from_millisecond(at_ms as i64).unwrap_or_default();
    at.to_zoned(zone.clone()).strftime("%-I:%M %p").to_string()
}

fn day_name(date: Date, zone: &TimeZone) -> String {
    let today = rows::date(now_ms(), zone);
    if date == today {
        "Today".into()
    } else if Some(date) == today.yesterday().ok() {
        "Yesterday".into()
    } else if date.year() == today.year() {
        date.strftime("%A, %-d %B").to_string()
    } else {
        date.strftime("%-d %B %Y").to_string()
    }
}

/// When something was written, for a list that has no headings for days.
pub(super) fn when(at_ms: u64, zone: &TimeZone) -> String {
    let day = rows::date(at_ms, zone);
    let time = time(at_ms, zone);
    match day == rows::date(now_ms(), zone) {
        true => time,
        false => format!("{} {time}", day_name(day, zone)),
    }
}

/// A post as blocks, which are drawn and measured one by one.
pub(super) fn cut(by: By, text: &str) -> Rc<Body> {
    let text = text.trim().replace("\r\n", "\n");
    // Nobody else's words can hide some of themselves.
    Rc::new(Body::markdown(&match by {
        By::User => text,
        _ => visible(&text).into_owned(),
    }))
}

/// How many blocks a long post shows at first.
pub(super) fn start(body: &Body) -> usize {
    let (mut bytes, mut lines, mut start) = (0, 0, 0);
    while start < body.len() && (start == 0 || bytes < START_BYTES && lines < START_LINES) {
        bytes += body.bytes(start);
        lines += body.row(start).lines as usize;
        start += 1;
    }
    start
}

/// The first `shown` blocks. `name` keeps what the user selected in them apart
/// from other posts.
pub(super) fn blocks(
    name: String,
    body: &Body,
    shown: usize,
    format: Words<'_>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let name = SharedString::from(name);
    let mut column = div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .text_size(ui::pt(14.))
        .line_height(ui::pt(21.));
    for part in 0..shown {
        let words = body.part(part);
        let key = (name.clone(), part);
        let gap = match part {
            0 => 0.,
            _ => body.row(part).gap.into(),
        };
        column = column.child(div().w_full().pt(px(gap)).child(format.block(
            key,
            words,
            body.row(part).code,
            window,
            cx,
        )));
    }
    column
}

/// What the author of a post goes by. An agent keeps the name it had when it
/// wrote this, whatever the team is now.
pub(super) fn author(board: &Board, post: &Post) -> String {
    let agent = match post.by {
        By::Globe => return "Globe".into(),
        By::User if board.user().is_empty() => return "You".into(),
        By::User => return board.user().to_owned(),
        By::Main => Agent::Main,
        By::Task(id) => Agent::Task(id),
    };
    match (post.seat.as_deref(), board.state()) {
        (Some(seat), Some(state)) => state.label(post.by, seat),
        _ => board.label(agent),
    }
}

/// A row with the author's picture and name, and `content` beside it.
pub(super) fn signed(
    board: &Board,
    post: &Post,
    when: String,
    width: Pixels,
    aside: Option<Div>,
    content: AnyElement,
    cx: &App,
) -> Div {
    let name = author(board, post);
    let seat = seat(board, post);
    let model = seat.map(|seat| models::name(&seat.model, cx));
    let room = f32::from(width) / crate::text_size::scale(cx);
    let compact_need = aside.is_some() && room < 630.;
    let aside = aside.filter(|_| !compact_need);
    let name_and_avatar = 98. + name.chars().count() as f32 * 7.5;
    let with_date = compact_need || room <= 0. || room >= name_and_avatar + 100.;
    let model = model.filter(|model| {
        !compact_need
            && (room <= 0. || room >= name_and_avatar + 130. + model.chars().count() as f32 * 6.5)
    });
    let quiet = |text: String| {
        div()
            .flex_shrink_0()
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED)
            .child(text)
    };
    div()
        .flex()
        .gap(ui::pt(GAP))
        .child(picture(board, post, AVATAR, true))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(7.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(ui::pt(14.))
                                .font_weight(FontWeight::BOLD)
                                .child(name),
                        )
                        .children(
                            (!compact_need && matches!(post.by, By::Main | By::Task(_))).then(
                                || {
                                    div()
                                        .px(px(5.))
                                        .rounded(px(4.))
                                        .bg(ui::BOARD_AGENT)
                                        .flex_shrink_0()
                                        .text_color(white())
                                        .text_size(ui::pt(10.))
                                        .line_height(ui::pt(15.))
                                        .font_weight(FontWeight::BOLD)
                                        .child("AGENT")
                                },
                            ),
                        )
                        .children(
                            model.map(|model| quiet(model).flex_shrink(4.).min_w_0().truncate()),
                        )
                        .children(
                            with_date.then(|| quiet(when).flex_shrink(2.).min_w_0().truncate()),
                        )
                        .children(aside),
                )
                .child(content),
        )
}

impl Channel {
    fn body(&mut self, seq: u64, by: By, text: &str) -> Rc<Body> {
        let body = self.bodies.entry(seq);
        body.or_insert_with(|| cut(by, text)).clone()
    }

    /// Markdown, as a reply in a chat shows it. `whole` leaves out the button
    /// that shows the rest.
    fn text(
        &mut self,
        seq: u64,
        post: &Post,
        text: &str,
        whole: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let body = self.body(seq, post.by, text);
        let start = start(&body);
        let long = !whole && start < body.len();
        let open = self.whole.contains(&seq);
        let shown = if long && !open { start } else { body.len() };
        let format = Words {
            board: &self.board,
            seq,
            entry: post,
            prefix: self.place == super::Place::Main,
            channel: Some(cx.weak_entity()),
        };
        let column = blocks(format!("post-{seq}"), &body, shown, format, window, cx);
        column.when(long, |column| {
            let title = if open { "Show less" } else { "Show more" };
            column.child(
                div().flex().pt(px(6.)).child(
                    button("show-more", title)
                        .small()
                        .acts_on(Serial(seq as usize))
                        .on_click(cx.listener(|this, seq: &Serial, _, cx| {
                            this.show_whole(seq.0 as u64, cx);
                        })),
                ),
            )
        })
    }

    /// What somebody wrote, under their name or under what they wrote before it.
    fn written(
        &self,
        entry: &rows::Line,
        post: &Post,
        aside: Option<Div>,
        content: AnyElement,
        cx: &App,
    ) -> Div {
        if entry.joined {
            return div()
                .flex()
                .gap(ui::pt(GAP))
                .child(
                    div()
                        .w(ui::pt(AVATAR))
                        .flex_shrink_0()
                        .text_right()
                        .whitespace_nowrap()
                        .text_size(ui::pt(10.))
                        .text_color(ui::FAINT)
                        .pt(ui::pt(4.))
                        .opacity(
                            if self.actions.row_hover == Some(entry.seq)
                                || self.actions.bar_hover == Some(entry.seq)
                            {
                                1.
                            } else {
                                0.
                            },
                        )
                        .child(time(post.at_ms, &self.zone)),
                )
                .child(div().min_w_0().flex_1().child(content));
        }
        let time = time(post.at_ms, &self.zone);
        signed(
            self.board.read(cx),
            post,
            time,
            self.width,
            aside,
            content,
            cx,
        )
    }

    pub(super) fn row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.rows.get(index).cloned() else {
            return Empty.into_any_element();
        };
        let last = index + 1 == self.rows.len();
        let line = div()
            .w_full()
            .px(px(18.))
            .when(index == 0, |line| line.pt(px(10.)))
            .when(last, |line| line.pb(px(12.)));
        let post_line = match row {
            Row::Day(date) => return line.child(self.day(date)).into_any_element(),
            Row::Note { seq, text } => {
                let time = self
                    .board
                    .read(cx)
                    .state()
                    .and_then(|s| s.posts.get(&seq))
                    .map(|post| time(post.at_ms, &self.zone))
                    .unwrap_or_default();
                let text = visible(&text).into_owned();
                return line
                    .pl(ui::pt(18. + AVATAR + GAP))
                    .py(px(4.))
                    .text_size(ui::pt(12.))
                    .line_height(ui::pt(17.))
                    .text_color(ui::MUTED)
                    .child(format!("{text} · {time}"))
                    .into_any_element();
            }
            Row::Post(post_line) => post_line,
        };
        let seq = post_line.seq;
        let board = self.board.read(cx);
        let Some(post) = board.state().and_then(|s| s.posts.get(&seq)).cloned() else {
            return Empty.into_any_element();
        };
        let line = line.debug_selector(move || format!("post-{seq}"));
        if let (super::Place::Task(id), Fact::Assigned { .. }) = (self.place, &post.fact) {
            return line
                .child(self.prompt(id, &post, window, cx))
                .into_any_element();
        }

        let (text, choices) = if post_line.answer.is_some() {
            asked(board, seq, &post.fact)
        } else {
            (post.fact.words().unwrap_or_default().to_owned(), Vec::new())
        };
        let words = if post_line.removed {
            div()
                .text_size(ui::pt(13.))
                .text_color(ui::MUTED)
                .child("You removed this post.")
        } else {
            self.text(seq, &post, &text, false, window, cx)
        };
        let buttons = post_line
            .answer
            .filter(|answer| *answer != rows::Answer::Skipped)
            .map(|answer| options(&self.board, seq, &choices, answer));
        let marks = (!post_line.removed
            && (!post_line.seen.is_empty()
                || !post_line.reactions.is_empty()
                || self.actions.reactions == Some(seq)))
        .then(|| self.marks(&post_line, cx));
        let content = div()
            .flex()
            .flex_col()
            .items_start()
            .child(words.debug_selector(move || format!("words-{seq}")))
            .children(
                post_line
                    .thread
                    .as_ref()
                    .map(|thread| self.card(thread, cx)),
            )
            .children(buttons)
            .children(marks);
        let row = self.written(&post_line, &post, None, content.into_any_element(), cx);
        let needs_user = post_line.answer.is_some()
            || match post.fact {
                Fact::Posted { needs_user, .. } | Fact::Moved { needs_user, .. } => needs_user,
                _ => false,
            };
        let focus = self.post_focus(seq, window, cx);
        let show_bar = !post_line.removed
            && post.fact.words().is_some()
            && (self.actions.row_hover == Some(seq)
                || self.actions.bar_hover == Some(seq)
                || focus.contains_focused(window, cx));
        let bar = show_bar.then(|| {
            div()
                .id(("board-bar", seq))
                .absolute()
                .right(px(16.))
                .top(px(-16.))
                .on_hover(cx.listener(move |this, over, _, cx| {
                    Self::hover(&mut this.actions.bar_hover, seq, *over, cx);
                }))
                .child(self.post_bar(&post_line, &post, cx))
        });
        let line = line
            .id(("board-post", seq))
            .relative()
            .track_focus(&focus)
            .on_hover(cx.listener(move |this, over, _, cx| {
                Self::hover(&mut this.actions.row_hover, seq, *over, cx);
            }))
            .py(px(4.))
            .when(needs_user && !post_line.removed, |line| {
                line.debug_selector(move || format!("mention-{seq}"))
                    .bg(ui::BOARD_MENTION)
                    .border_l_2()
                    .border_color(ui::WARNING)
                    .pl(px(16.))
            })
            .when(self.marked(seq), |line| line.bg(ui::SELECTED))
            .children(post_line.reply.map(|reply| {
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
                    .child(self.quote(reply, cx))
            }))
            .child(row)
            .children(bar);
        // The list doesn't count a margin in the height of a row.
        div()
            .w_full()
            .when(!post_line.joined, |space| space.pt(px(13.)))
            .when(last, |space| space.pb(px(12.)))
            .child(line)
            .into_any_element()
    }

    fn hover(hover: &mut Option<u64>, seq: u64, over: bool, cx: &mut Context<Self>) {
        if over {
            *hover = Some(seq);
        } else if *hover == Some(seq) {
            *hover = None;
        } else {
            return;
        }
        cx.notify();
    }

    fn post_focus(&self, seq: u64, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        let channel = cx.weak_entity();
        let focus = window.use_keyed_state(("board-post-focus", seq), cx, |window, cx| {
            let focus = cx.focus_handle().tab_stop(true);
            let blur = channel.clone();
            let gained = window.on_focus_in(&focus, cx, move |_, cx| {
                let _ = channel.update(cx, |_, cx| cx.notify());
            });
            let lost = window.on_focus_out(&focus, cx, move |_, _, cx| {
                let _ = blur.update(cx, |_, cx| cx.notify());
            });
            (focus, gained, lost)
        });
        focus.read(cx).0.clone()
    }

    fn day(&self, date: Date) -> Div {
        let name = day_name(date, &self.zone);
        let rule = || div().flex_1().h(px(1.)).bg(ui::BORDER);
        div()
            .debug_selector(|| "board-day".into())
            .flex()
            .items_center()
            .gap(px(10.))
            .pt(px(12.))
            .pb(px(4.))
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED)
            .child(rule())
            .child(name)
            .child(rule())
    }

    fn card(&self, thread: &Thread, cx: &mut Context<Self>) -> impl IntoElement {
        let Thread {
            id,
            state,
            working,
            doing,
            replies,
        } = *thread;
        let count = match replies {
            0 => "No replies".into(),
            1 => "1 reply".to_owned(),
            count => format!("{count} replies"),
        };
        button(format!("task-card-{id}"), format!("Thread T{id}"))
            .small()
            .gap(px(7.))
            .child(state_dot(state, working))
            .child(format!("Thread T{id}"))
            .child(
                div()
                    .text_color(ui::MUTED)
                    .child(format!("{doing} · {count}")),
            )
            .acts_on(Serial(id.0 as usize))
            .on_click(cx.listener(|_, id: &Serial, _, cx| {
                cx.emit(Go::To(super::Place::Task(TaskId(id.0 as u64))));
            }))
    }

    /// All that the agent was told, since the user may want to check it.
    fn prompt(
        &mut self,
        id: TaskId,
        post: &Post,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let board = self.board.read(cx);
        let Some(task) = board.task(id).cloned() else {
            return div();
        };
        let (from, to) = (board.label(Agent::Main), board.label(Agent::Task(id)));
        let words = self.text(id.0, post, &task.text, true, window, cx);
        let heading = format!(
            "Prompt from {from} to {to} · {}",
            time(post.at_ms, &self.zone)
        );
        div()
            .debug_selector(|| "task-prompt".into())
            .my(px(8.))
            .pl(px(13.))
            .border_l_2()
            .border_color(ui::ACCENT)
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .text_size(ui::pt(12.))
                    .text_color(ui::MUTED)
                    .child(heading),
            )
            .child(words)
    }
}

/// What a question says and its options.
pub(super) fn asked(board: &Board, seq: u64, fact: &Fact) -> (String, Vec<String>) {
    let open = board.state().and_then(|state| state.questions.get(&seq));
    match (fact, open) {
        (Fact::Asked { text, options }, _) => (text.clone(), options.clone()),
        (_, Some(open)) => (open.text.clone(), open.options.clone()),
        (fact, None) => (
            fact.note(&board.label(Agent::Main)).unwrap_or_default(),
            vec!["Go on".into(), "Stop here".into()],
        ),
    }
}

pub(super) fn now_ms() -> u64 {
    crate::history::millis(std::time::SystemTime::now())
}
