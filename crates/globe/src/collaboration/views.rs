//! Native team workspace, projected from the current member's authorized view.
use super::{Act, Dialog, Member, Page, Post, Progress, Pull, Role, Room, Run, Team, View, icon};
use gpui::{prelude::*, *};
use std::collections::HashMap;

mod chat;
mod inbox;
mod mentions;
mod navigation;
mod pulls;

const BACK: u32 = 0x1b1d21;
const SIDE: u32 = 0x17191b;
const RAIL: u32 = 0x141618;
const LINE: u32 = 0x313337;
const SELECT: u32 = 0x414448;
const FG: u32 = 0xe3e4e6;
const WHITE: u32 = 0xf8f8fa;
const DIM: u32 = 0xb4b5b9;
const GRAY: u32 = 0x97999e;
const LINK: u32 = 0x51c2f1;
const GREEN: u32 = 0x40c49a;
const SEND: u32 = 0x007a5a;
const AMBER: u32 = 0xf5bb35;
const PINK: u32 = 0xe6819c;
const FIELD: u32 = 0x222428;
const TINT: u32 = 0x153c4e;

fn row() -> Div {
    div().flex().flex_row().items_center().min_w_0()
}
fn col() -> Div {
    div().flex().flex_col().min_w_0().min_h_0()
}
fn space() -> Div {
    div().flex_1().min_w_0()
}
fn rule() -> Div {
    div().h(px(1.)).w_full().flex_shrink_0().bg(rgb(LINE))
}
fn text(s: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size + 5.))
        .text_color(rgb(color))
        .child(s.into())
}
fn line(s: impl Into<SharedString>, size: f32, color: u32) -> Div {
    text(s, size, color).truncate().min_w_0()
}
fn bold(s: impl Into<SharedString>, size: f32, color: u32) -> Div {
    line(s, size, color).font_weight(FontWeight::BOLD)
}
fn small(s: impl Into<SharedString>) -> Div {
    line(s, 12., DIM)
}
fn label(s: impl Into<SharedString>) -> Div {
    line(s, 14., DIM)
}
fn pill(t: &'static str, c: u32) -> Div {
    line(t, 11.5, c)
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(rgb(0x303237))
}
fn face(id: u64, size: f32) -> Div {
    if id == 0 {
        return row()
            .size(px(size))
            .flex_shrink_0()
            .rounded(px(size * 0.19))
            .justify_center()
            .bg(rgb(0xe4edee))
            .child(icon("globe", size * 0.64, 0x213e46));
    }
    const SWATCHES: [(u32, u32); 8] = [
        (0x56184f, 0xfff4fb),
        (0x137993, 0xd8fbff),
        (0xf2bc33, 0xfffaed),
        (0x049f88, 0xe1fffa),
        (0xd05d68, 0xffeeec),
        (0x604bd5, 0xf2edff),
        (0x24704d, 0xd6faed),
        (0xbc4e0a, 0xffeee5),
    ];
    let (ink, base) = SWATCHES[(id - 1) as usize % SWATCHES.len()];
    let silhouette = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 40"><circle cx="20" cy="14.3" r="9.45"/><path d="M2 42c0-10 8-16 18-16s18 6 18 16z"/></svg>"#;
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px(size * 0.19))
        .bg(rgb(base))
        .overflow_hidden()
        .child(svg().data(silhouette).size(px(size)).text_color(rgb(ink)))
}
fn scroll(id: &'static str) -> Stateful<Div> {
    col().flex_1().id(id).overflow_y_scroll()
}
fn empty(icon_name: &str, title: &'static str, hint: &'static str) -> Div {
    col()
        .flex_1()
        .min_h(px(150.))
        .justify_center()
        .items_center()
        .px(px(24.))
        .gap(px(8.))
        .child(icon(icon_name, 28., DIM))
        .child(bold(title, 17., WHITE))
        .child(text(hint, 14., DIM).max_w(px(360.)).text_center())
}
fn heading(glyph: &str, name: impl Into<SharedString>) -> Div {
    row()
        .h(px(51.))
        .px(px(15.))
        .flex_shrink_0()
        .gap(px(8.))
        .child(icon(glyph, 19., DIM))
        .child(bold(name, 18., WHITE))
}
fn action_label(title: impl Into<SharedString>, primary: bool) -> Div {
    row()
        .justify_center()
        .flex_shrink_0()
        .px(px(11.))
        .h(px(30.))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if primary { SEND } else { 0x585a5f }))
        .when(primary, |d| d.bg(rgb(SEND)))
        .child(bold(title, 13., WHITE))
}
fn page(room: Room) -> Act {
    Act::Go(Page::Room(room))
}
fn direct(id: u64) -> Act {
    page(Room::Direct(id))
}
fn count(n: usize) -> Div {
    row()
        .justify_center()
        .flex_shrink_0()
        .rounded_full()
        .bg(rgb(PINK))
        .px(px(6.))
        .h(px(17.))
        .child(bold(
            if n > 99 {
                "99+".to_string()
            } else {
                n.to_string()
            },
            11.,
            0x271622,
        ))
}

struct Ui<'a, 'cx> {
    team: &'a Team,
    view: &'a View,
    cx: &'a Context<'cx, Team>,
    compact: bool,
    latest: HashMap<&'a Room, &'a Post>,
    unread: HashMap<&'a Room, usize>,
    replies: HashMap<u64, Vec<&'a Post>>,
}

pub(super) fn is_unread(view: &View) -> impl Fn(&Post) -> bool + '_ {
    let seen = view
        .seen
        .iter()
        .map(|(room, last)| (room, *last))
        .collect::<HashMap<_, _>>();
    move |post: &Post| {
        if post.author == view.me {
            return false;
        }
        let root = post.reply.unwrap_or(post.id);
        let read_in_thread = view
            .thread_seen
            .get(&root)
            .is_some_and(|last| post.id <= *last);
        let read_in_room =
            post.reply.is_none() && seen.get(&post.room).is_some_and(|last| post.id <= *last);
        !read_in_thread && !read_in_room
    }
}

pub(super) fn workspace(
    team: &Team,
    view: &View,
    window: &mut Window,
    cx: &mut Context<Team>,
) -> Div {
    let compact = window.viewport_size().width < px(1050.);
    let mut ui = Ui {
        team,
        view,
        cx,
        compact,
        latest: HashMap::new(),
        unread: HashMap::new(),
        replies: HashMap::new(),
    };
    let unread = is_unread(view);
    for post in &view.posts {
        ui.latest.insert(&post.room, post);
        if let Some(root) = post.reply {
            ui.replies.entry(root).or_default().push(post);
        }
        if unread(post) {
            *ui.unread.entry(&post.room).or_default() += 1;
        }
    }
    let pane = if team.search() && !team.query.trim().is_empty() {
        ui.search()
    } else {
        let home = |body: Div| {
            row()
                .items_stretch()
                .flex_1()
                .min_h_0()
                .child(ui.sidebar())
                .child(body)
        };
        match &team.page {
            Page::Room(Room::Direct(id)) => ui.dms(*id),
            Page::Room(Room::Lead) => ui.agents(),
            Page::Activity(selection) => ui.activity(*selection),
            Page::Room(Room::Pull(n)) => home(ui.pull(*n)),
            Page::Room(room) => home(ui.conversation(room, None)),
            Page::Members => home(ui.members()),
            Page::Pulls => home(ui.pulls()),
            Page::Files => home(ui.files()),
            Page::Thread(id) => home(ui.thread(*id)),
            Page::Threads => home(ui.threads()),
            Page::Drafts => home(ui.drafts()),
        }
    };
    row()
        .items_stretch()
        .size_full()
        .flex_1()
        .min_h_0()
        .bg(rgb(BACK))
        .text_color(rgb(FG))
        .when(!compact, |d| d.child(ui.project()))
        .child(ui.rail())
        .child(pane)
}

impl Ui<'_, '_> {
    fn hit(&self, d: Div, a: Act) -> Stateful<Div> {
        self.team.action(d, a, self.cx)
    }
    fn tool(&self, n: &str, a: Act) -> Stateful<Div> {
        self.hit(
            row()
                .size(px(28.))
                .rounded(px(5.))
                .justify_center()
                .child(icon(n, 17., DIM)),
            a,
        )
    }
    fn button(&self, t: impl Into<SharedString>, a: Act, primary: bool) -> Stateful<Div> {
        self.hit(action_label(t, primary), a)
    }
    fn tab(&self, t: &str, ic: &str, on: bool, a: Act) -> Stateful<Div> {
        self.hit(
            row()
                .gap(px(6.))
                .h(px(37.))
                .px(px(if self.compact { 4. } else { 7. }))
                .border_b_2()
                .border_color(rgb(if on { WHITE } else { BACK }))
                .child(icon(ic, 15., if on { WHITE } else { DIM }))
                .child(bold(t.to_owned(), 13.5, if on { WHITE } else { DIM })),
            a,
        )
    }
    fn name(&self, id: u64) -> &str {
        if id == 0 {
            "Globe"
        } else {
            self.view.member(id).map_or("Former member", |m| &m.name)
        }
    }
    fn room_name(&self, r: &Room) -> String {
        match r {
            Room::Channel(n) => format!("#{n}"),
            Room::Direct(i) => self.name(*i).to_owned(),
            Room::Lead => "Project lead".into(),
            Room::Pull(n) => format!("#pr-{n}"),
        }
    }
    fn destination(&self, p: &Post) -> Act {
        match &p.room {
            Room::Pull(_) => page(p.room.clone()),
            _ => Act::Go(Page::Thread(p.reply.unwrap_or(p.id))),
        }
    }
    fn preview(&self, p: &Post) -> String {
        if p.body.is_empty() {
            return p.file.as_ref().map(|f| f.name.clone()).unwrap_or_default();
        }
        p.body
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(145)
            .collect()
    }
}
