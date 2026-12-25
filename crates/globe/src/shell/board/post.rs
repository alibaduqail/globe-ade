//! How one row of a place looks. An agent's words stay under its name, in a box
//! that they can't draw outside of.
use super::{
    Board,
    channel::{Channel, Go, options},
    rows::{self, Row, note, state_name},
};
use crate::{
    live::chunks::Body,
    logo, models,
    press::{Press, Serial},
    theme::Accent,
};
use globe_core::readable::visible;
use globe_engine::board::{Agent, By, Fact, Post, Seat, TaskId, TaskState};
use gpui::{prelude::*, *};
use gpui_component::text::{TextView, TextViewState};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use std::rc::Rc;

pub(super) const MUTED: u32 = 0xa5a1b3;
const AVATAR: f32 = 30.;
const GAP: f32 = 11.;
/// A longer post shows its start until the user asks for the rest.
const START_BYTES: usize = 2200;
const START_LINES: usize = 26;

pub(super) fn small(id: &'static str, title: impl Into<SharedString>) -> Stateful<Div> {
    let title = title.into();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(title.clone())
        .tab_index(0)
        .focus_visible(|s| s.border_1().border_color(rgba(0xffffffb0)))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .h(px(25.))
        .px(px(10.))
        .rounded(px(7.))
        .text_size(px(12.))
        .cursor_pointer()
        .text_color(rgb(0xe6e4ee))
        .bg(rgba(0xffffff17))
        .hover(|s| s.opacity(0.82))
        .child(title)
}

/// Whether an agent is in a turn.
pub(super) fn dot(working: bool) -> Div {
    div()
        .size(px(8.))
        .flex_shrink_0()
        .rounded_full()
        .map(|dot| match working {
            true => dot.bg(rgb(0x7fd6a4)),
            false => dot.border_1().border_color(rgba(0xffffff70)),
        })
}

pub(super) fn state_color(state: TaskState) -> u32 {
    match state {
        TaskState::Assigned => 0xcecad9,
        TaskState::Working => 0x7fd6a4,
        TaskState::Ready => 0xf2c66d,
        TaskState::Blocked => 0xffaca9,
        TaskState::Done | TaskState::Dropped => 0x9a96a6,
    }
}

/// A filled dot is a task that somebody has to do something for, or is doing.
pub(super) fn state_dot(state: TaskState, working: bool) -> Div {
    let color = rgb(state_color(state));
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
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .children(mark.map(|provider| logo::mark(provider, px(12.))))
        .child(div().min_w_0().truncate().child(board.label(who)))
}

/// An agent shows the logo of its provider, and the user their first letter.
fn avatar(name: &str, by: By, seat: Option<&Seat>) -> Div {
    if let Some(seat) = seat {
        return logo::tile(seat.model.provider, px(AVATAR));
    }
    let color = match by {
        By::Globe => rgba(0xffffff1f),
        _ => rgb(0xe9e6f2),
    };
    let tile = div()
        .size(px(AVATAR))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .bg(color)
        .text_color(rgb(0x1d1a26))
        .text_size(px(14.))
        .font_weight(FontWeight::BOLD);
    if by == By::Globe {
        return tile.child(
            svg()
                .data(include_bytes!("../../../../../assets/globe-mark.svg"))
                .size(px(18.))
                .text_color(rgb(0xe9e6f2)),
        );
    }
    let letter = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    tile.child(letter.to_uppercase().to_string())
}

fn time(at_ms: u64, zone: &TimeZone) -> String {
    let at = Timestamp::from_millisecond(at_ms as i64).unwrap_or_default();
    at.to_zoned(zone.clone()).strftime("%H:%M").to_string()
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
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let name = SharedString::from(name);
    let mut column = div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .text_size(px(14.))
        .line_height(px(21.));
    for part in 0..shown {
        let words = body.part(part);
        let key = (name.clone(), part);
        let state = window.use_keyed_state(key, cx, |_, cx| TextViewState::markdown(&words, cx));
        let gap = match part {
            0 => 0.,
            _ => body.row(part).gap.into(),
        };
        column = column.child(
            div().w_full().pt(px(gap)).child(
                // Links open nothing and pictures aren't fetched.
                TextView::new(&state)
                    .link(|_, _| None)
                    .image_source(|_| ImageSource::from("disabled-image"))
                    .w_full(),
            ),
        );
    }
    column
}

/// A row with the author's picture and name, and `content` beside it.
pub(super) fn signed(
    board: &Board,
    post: &Post,
    when: String,
    aside: Option<Div>,
    content: AnyElement,
    cx: &App,
) -> Div {
    let agent = match post.by {
        By::Main => Some(Agent::Main),
        By::Task(id) => Some(Agent::Task(id)),
        By::User | By::Globe => None,
    };
    // As it was when it wrote this, whatever the team is now.
    let seat = post.seat.as_deref();
    let name = match (agent, seat, board.state()) {
        (Some(_), Some(seat), Some(state)) => state.label(post.by, seat),
        (Some(agent), ..) => board.label(agent),
        _ if post.by == By::Globe => "Globe".into(),
        _ if board.user().is_empty() => "You".into(),
        _ => board.user().to_owned(),
    };
    let seat = seat.or_else(|| board.seat(agent?));
    let quiet = |text: String| {
        div()
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(text)
    };
    div()
        .flex()
        .gap(px(GAP))
        .pt(px(8.))
        .child(avatar(&name, post.by, seat).mt(px(2.)))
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
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .children(seat.map(|seat| quiet(models::name(&seat.model, cx))))
                        .child(quiet(when))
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
        by: By,
        text: &str,
        whole: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let body = self.body(seq, by, text);
        let start = start(&body);
        let long = !whole && start < body.len();
        let open = self.whole.contains(&seq);
        let shown = if long && !open { start } else { body.len() };
        let column = blocks(format!("post-{seq}"), &body, shown, window, cx);
        column.when(long, |column| {
            let title = if open { "Show less" } else { "Show more" };
            column.child(
                div().flex().pt(px(6.)).child(
                    small("show-more", title)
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
        joined: bool,
        post: &Post,
        aside: Option<Div>,
        content: AnyElement,
        cx: &App,
    ) -> Div {
        if joined {
            return div().pl(px(AVATAR + GAP)).pt(px(5.)).child(content);
        }
        let time = time(post.at_ms, &self.zone);
        signed(self.board.read(cx), post, time, aside, content, cx)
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
        let seq = match &row {
            Row::Day(date) => return line.child(self.day(*date)).into_any_element(),
            Row::Note { seq, text } => {
                let time = self.board.read(cx).state().and_then(|s| s.posts.get(seq));
                let time = time
                    .map(|post| self::time(post.at_ms, &self.zone))
                    .unwrap_or_default();
                let text = visible(text).into_owned();
                return line
                    .pl(px(18. + AVATAR + GAP))
                    .py(px(4.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(rgb(MUTED))
                    .child(format!("{text} · {time}"))
                    .into_any_element();
            }
            Row::Post { seq, .. } | Row::Question { seq, .. } => *seq,
            Row::Card { id, .. } | Row::Prompt(id) => id.0,
        };
        let board = self.board.read(cx);
        let Some(post) = board.state().and_then(|s| s.posts.get(&seq)).cloned() else {
            return Empty.into_any_element();
        };
        let line = line.debug_selector(move || format!("post-{seq}"));
        let row = match row {
            Row::Card {
                id,
                joined,
                state,
                working,
                replies,
            } => {
                let card = self.card(id, state, working, replies, cx);
                self.written(joined, &post, None, card.into_any_element(), cx)
            }
            Row::Prompt(id) => self.prompt(id, &post, window, cx),
            Row::Question { joined, answer, .. } => {
                let (text, choices) = asked(board, seq, &post.fact);
                let words = self.text(seq, post.by, &text, false, window, cx);
                let buttons = (answer != rows::Answer::Skipped)
                    .then(|| options(&self.board, seq, &choices, answer, cx));
                let content = div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(words)
                    .children(buttons);
                self.written(joined, &post, None, content.into_any_element(), cx)
            }
            Row::Post {
                joined, removed, ..
            } => {
                let words = if removed {
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(MUTED))
                        .child("You removed this post.")
                } else {
                    let text = rows::says(&post.fact).unwrap_or_default().to_owned();
                    self.text(seq, post.by, &text, false, window, cx)
                };
                let words = words.debug_selector(move || format!("words-{seq}"));
                let (moved, needs_user) = match post.fact {
                    Fact::Moved { to, needs_user, .. } => (Some(to), needs_user),
                    Fact::Posted { needs_user, .. } => (None, needs_user),
                    _ => (None, false),
                };
                let accent = cx.global::<Accent>().0;
                let joined = joined && moved.is_none();
                let aside = moved.map(|to| chip(to, post.by));
                let row = self.written(joined, &post, aside, words.into_any_element(), cx);
                // The user finds what was meant for them while scrolling.
                if needs_user && !removed {
                    return line
                        .child(
                            div()
                                .debug_selector(move || format!("mention-{seq}"))
                                .mx(px(-10.))
                                .px(px(10.))
                                .pb(px(8.))
                                .my(px(3.))
                                .rounded(px(9.))
                                .bg(accent.opacity(0.1))
                                .child(row),
                        )
                        .into_any_element();
                }
                row
            }
            Row::Day(_) | Row::Note { .. } => return Empty.into_any_element(),
        };
        line.child(row).into_any_element()
    }

    fn day(&self, date: Date) -> Div {
        let name = day_name(date, &self.zone);
        let rule = || div().flex_1().h(px(1.)).bg(rgba(0xffffff14));
        div()
            .debug_selector(|| "board-day".into())
            .flex()
            .items_center()
            .gap(px(10.))
            .pt(px(12.))
            .pb(px(4.))
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(rule())
            .child(name)
            .child(rule())
    }

    fn card(
        &self,
        id: TaskId,
        state: TaskState,
        working: bool,
        replies: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let board = self.board.read(cx);
        let (title, doing) = board.task(id).map_or_else(Default::default, |task| {
            (visible(&task.title).into_owned(), rows::doing(task))
        });
        let agent = Agent::Task(id);
        let name = board.label(agent);
        let count = match replies {
            0 => "No replies".into(),
            1 => "1 reply".to_owned(),
            count => format!("{count} replies"),
        };
        div()
            .id(("task-card", id.0))
            .debug_selector(move || format!("task-card-{id}"))
            .role(Role::Button)
            .aria_label(format!("Task: {title}, {name}, {doing}, {count}"))
            .tab_index(0)
            .focus_visible(|s| s.border_color(rgba(0xffffffb0)))
            .mt(px(4.))
            .max_w(px(520.))
            .px(px(13.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .rounded(px(11.))
            .border_1()
            .border_color(rgba(0xffffff1c))
            .bg(rgba(0xffffff0a))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(0xffffff14)))
            .child(
                div()
                    .line_clamp(2)
                    .text_size(px(14.))
                    .line_height(px(19.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(state_dot(state, working))
                    .child(who(board, agent))
                    .child(div().flex_shrink_0().child(format!("· {doing}")))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(cx.global::<Accent>().0)
                            .child(count),
                    ),
            )
            .acts_on((board_id(&self.board), Serial(id.0 as usize)))
            .on_click(
                cx.listener(|_, (_, Serial(id)): &(EntityId, Serial), _, cx| {
                    cx.emit(Go::To(super::Place::Task(TaskId(*id as u64))));
                }),
            )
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
        let words = self.text(id.0, post.by, &task.text, true, window, cx);
        let heading = format!(
            "Prompt from {from} to {to} · {}",
            time(post.at_ms, &self.zone)
        );
        div()
            .debug_selector(|| "task-prompt".into())
            .my(px(8.))
            .pl(px(13.))
            .border_l_2()
            .border_color(cx.global::<Accent>().0.opacity(0.75))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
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
            note(fact, &board.label(Agent::Main)).unwrap_or_default(),
            vec!["Go on".into(), "Stop here".into()],
        ),
    }
}

fn board_id(board: &Entity<Board>) -> EntityId {
    board.entity_id()
}

/// What a report did to its task.
fn chip(to: TaskState, by: By) -> Div {
    let words = match (to, by) {
        (TaskState::Assigned, _) => "Sent back",
        (to, _) => state_name(to),
    };
    div()
        .flex_shrink_0()
        .px(px(7.))
        .rounded(px(5.))
        .bg(rgb(state_color(to)).opacity(0.16))
        .text_size(px(11.))
        .text_color(rgb(state_color(to)))
        .child(words)
}

pub(super) fn now_ms() -> u64 {
    crate::history::millis(std::time::SystemTime::now())
}
