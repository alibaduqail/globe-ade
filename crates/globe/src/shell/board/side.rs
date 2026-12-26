//! The panel beside a chat: the tasks of the space, or the thread of one.
use super::{Place, post, rail::tasks, rows::doing, talk::Spot};
use crate::{
    chat::threads::ThreadsPanel,
    glyph,
    press::{Fixed, Press, Serial},
    shell::{CARD_INSET, Page, Shell, pane::reusable, status::Mark},
    ui::{self, button},
    work::{self, Part},
};
use globe_core::readable::visible;
use globe_engine::board::{Agent, TaskId};
use gpui::{prelude::*, *};
use std::{ops::Range, rc::Rc};

const WIDTH: f32 = 372.;
/// A chat that would be narrower than this is covered.
const CHAT: f32 = 400.;
const ROW: f32 = 56.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) enum Side {
    Tasks,
    Task(TaskId),
}

impl Shell {
    /// The panel, if this space has it open.
    pub(in crate::shell) fn side(&self) -> Option<Side> {
        let space = &self.spaces[self.active];
        let here = self.talk.is_none() && space.page == Page::Chat && self.has_board(self.active);
        space.side.filter(|_| here)
    }

    /// Puts the panel beside `chat`, or over it where there is no room for both.
    pub(in crate::shell) fn with_side(
        &mut self,
        chat: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let side = self.side();
        let panel = self
            .has_board(self.active)
            .then(|| ThreadsPanel(side.is_some()));
        if cx.try_global::<ThreadsPanel>() != panel.as_ref() {
            match panel {
                Some(panel) => cx.set_global(panel),
                None => drop(cx.remove_global::<ThreadsPanel>()),
            }
        }
        let left = match self.sidebar_collapsed {
            true => CARD_INSET,
            false => self.sidebar_size(window).width,
        };
        let room = window.viewport_size().width - CARD_INSET - left;
        self.covered = side.is_some() && room < px(WIDTH + CHAT);
        let Some(side) = side else {
            return chat(self, window, cx);
        };
        let content = match side {
            Side::Tasks => reusable(&self.side_list, window),
            Side::Task(id) => {
                let channel = self.channel(self.active, Place::Task(id), window, cx);
                reusable(&channel, window)
            }
        };
        let bar = div()
            .h(ui::HEADER)
            .flex_shrink_0()
            .border_b_1()
            .border_color(ui::BORDER)
            .pl(px(18.))
            .pr(px(14.))
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Threads"),
            )
            .child(
                button("side-close", "Close threads")
                    .icon(glyph::CLOSE)
                    .quiet()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.show_side(None, w, cx))),
            );
        let panel = div()
            .debug_selector(|| "threads-panel".into())
            .track_focus(&self.side_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "escape" {
                    let back = matches!(this.side(), Some(Side::Task(_)));
                    this.show_side(back.then_some(Side::Tasks), w, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .child(div().flex_1().min_h_0().child(content));
        if self.covered {
            return panel;
        }
        let chat = chat(self, window, cx);
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(chat))
            .child(
                panel
                    .w(px(WIDTH))
                    .flex_shrink_0()
                    .border_l_1()
                    .border_color(ui::BORDER),
            )
    }

    pub(in crate::shell) fn show_side(
        &mut self,
        side: Option<Side>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_board(self.active) {
            return;
        }
        if self.talk.is_some() || self.spaces[self.active].page != Page::Chat {
            self.show(Page::Chat, window, cx);
        }
        self.spaces[self.active].side = side;
        match side {
            None => {
                self.covered = false;
                self.focus_page(window, cx);
            }
            Some(Side::Tasks) => window.focus(&self.side_focus, cx),
            Some(Side::Task(id)) => {
                let channel = self.channel(self.active, Place::Task(id), window, cx);
                channel.update(cx, |channel, cx| channel.focus(window, cx));
                self.look_at_board(window, cx);
            }
        }
        cx.notify();
    }

    pub(in crate::shell) fn toggle_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let side = match self.side() {
            Some(_) => None,
            // It was open here before Main Chat covered it.
            None => self.spaces[self.active].side.or(Some(Side::Tasks)),
        };
        self.show_side(side, window, cx);
    }

    pub(in crate::shell) fn side_tasks(
        &mut self,
        _: EntityId,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let board = self.spaces[self.active].board.read(cx);
        let (mut all, closed) = board.state().map(tasks).unwrap_or_default();
        all.extend(closed);
        if all.is_empty() {
            let words = match board.state() {
                None => "Reading the board…",
                Some(_) => {
                    "No tasks yet. When the main agent gives work to another one, it shows up here."
                }
            };
            return div()
                .debug_selector(|| "side-empty".into())
                .p(px(18.))
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(ui::MUTED)
                .child(words)
                .into_any_element();
        }
        let all = Rc::new(all);
        let count = all.len();
        let rows = cx.processor(move |this, range: Range<usize>, _, cx| {
            let ids = all.get(range).unwrap_or_default().iter();
            ids.map(|id| this.side_row(*id, cx)).collect::<Vec<_>>()
        });
        uniform_list("side-tasks", count, rows)
            .size_full()
            .px(px(8.))
            .py(px(8.))
            .into_any_element()
    }

    fn side_row(&self, id: TaskId, cx: &Context<Self>) -> AnyElement {
        work::drew(Part::ThreadRow);
        let space = &self.spaces[self.active];
        let board = space.board.read(cx);
        let Some(task) = board.task(id) else {
            return Empty.into_any_element();
        };
        let working = board
            .state()
            .is_some_and(|state| state.running.contains(&Agent::Task(id)));
        let title = visible(&task.title).into_owned();
        let agent = Agent::Task(id);
        let doing = doing(board, id, task);
        let label = format!("{title}, {}, {doing}", board.label(agent));
        div()
            .id(("side-task", id.0))
            .debug_selector(move || format!("side-task-{id}"))
            .role(Role::Button)
            .aria_label(label)
            .tab_index(0)
            .focus_visible(|s| s.bg(rgba(0xffffff24)))
            .h(px(ROW))
            .w_full()
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(9.))
            .cursor_pointer()
            .hover(|s| s.bg(ui::HOVER))
            .when(!task.state.open(), |row| row.opacity(0.62))
            .child(post::state_dot(task.state, working))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .text_size(px(12.))
                            .text_color(ui::MUTED)
                            .child(post::who(board, agent))
                            .child(div().flex_shrink_0().child(format!("· {doing}"))),
                    ),
            )
            .acts_on((space.id(), Serial(id.0 as usize)))
            .on_click(
                cx.listener(|this, (space, Serial(id)): &(EntityId, Serial), w, cx| {
                    if this.find(*space) == Some(this.active) {
                        this.show_side(Some(Side::Task(TaskId(*id as u64))), w, cx);
                    }
                }),
            )
            .into_any_element()
    }

    /// The row of the main agent, which has no place in the thread list.
    pub(in crate::shell) fn main_agent_row(
        &self,
        index: usize,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let space = &self.spaces[index];
        let main = space.glance.main.as_deref();
        let chat = main.and_then(|id| space.threads.iter().find(|chat| chat.read(cx).id() == id));
        let mark = chat.and_then(|chat| chat.read(cx).with_summary(|chat| Mark::of(&chat)));
        let selected = space.page == Page::Chat && chat == space.threads.get(space.selected);
        let seat = &space.board.read(cx).team().main;
        let name = seat.label();
        let label = match mark {
            Some(mark) => format!("{name}, main agent, {}", mark.label()),
            None => format!("{name}, main agent"),
        };
        div()
            .id("main-agent")
            .debug_selector(|| "main-agent".into())
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(selected)
            .h(px(34.))
            .mb(px(5.))
            .px(px(10.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(9.))
            .cursor_pointer()
            .map(|row| match selected {
                true => row.bg(ui::SIDE_SELECTED),
                false => row.hover(|s| s.bg(ui::SIDE_HOVER)),
            })
            .child(crate::logo::mark(seat.model.provider, px(15.)))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .children(mark.map(|mark| mark.icon(px(14.), true, cx)))
            .acts_on((space.id(), main.map(str::to_owned)))
            .on_click(cx.listener(
                |this, (space, thread): &(EntityId, Option<String>), w, cx| {
                    if this.find(*space) != Some(this.active) {
                        return;
                    }
                    match thread {
                        Some(thread) => this.open_agent(thread, w, cx),
                        None => this.show_talk(Spot::At(Place::Main), w, cx),
                    }
                },
            ))
    }
}
