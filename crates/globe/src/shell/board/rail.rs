//! Project sidebar navigation for the message board, task threads and agents.
use super::{Place, Spot, post, rows::doing};
use crate::{
    chat::{self, State as ChatState},
    glyph, logo, models,
    press::{Fixed, Press, Serial},
    shell::{Page, Shell, pane::reusable},
    ui::{self, Tip},
    work::{self, Part},
};
use globe_core::readable::visible;
use globe_engine::board::{Agent, State, TaskId};
use gpui::{prelude::*, *};
use std::ops::Range;

const LINE: f32 = 30.;

/// One line beside the boxes. All are as high as each other.
#[derive(Clone, PartialEq)]
enum Line {
    Needs,
    Chat,
    Heading(&'static str),
    Hint(&'static str),
    Task(TaskId),
    /// Shows or hides the closed tasks.
    Older(usize),
    Agent(Option<String>),
}

/// How much waits for the user.
pub(in crate::shell) fn badge(name: &'static str, count: usize) -> Div {
    div()
        .debug_selector(move || name.into())
        .min_w(px(16.))
        .h(px(16.))
        .px(px(4.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(rgb(chat::color(ChatState::Waiting)))
        .text_color(ui::ON_ACCENT)
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .child(match count {
            0..=99 => count.to_string(),
            _ => "99+".into(),
        })
}

/// The tasks to list: open ones first, and the newest of each first.
pub(super) fn tasks(state: &State) -> (Vec<TaskId>, Vec<TaskId>) {
    let ids = state.tasks.iter().rev();
    let (open, closed): (Vec<_>, Vec<_>) = ids.partition(|(_, task)| task.state.open());
    let ids = |list: Vec<(&TaskId, _)>| list.into_iter().map(|(id, _)| *id).collect();
    (ids(open), ids(closed))
}

impl Shell {
    pub(in crate::shell) fn has_messages(&self, index: usize) -> bool {
        !self.placeholder && self.spaces[index].origin == crate::shell::Origin::Project
    }

    pub(in crate::shell) fn open_messages(&self, cx: &mut App) {
        if self.has_messages(self.active) {
            let project = &self.spaces[self.active].project;
            crate::collaboration::open(project.root.clone(), project.name(), cx);
        }
    }

    pub(in crate::shell) fn messages_button(
        &self,
        index: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id("team-messages")
            .debug_selector(|| "team-messages".into())
            .role(Role::Button)
            .aria_label("Team messages")
            .tab_index(0)
            .focus_visible(|s| s.bg(ui::SIDE_SELECTED))
            .h(px(32.))
            .w_full()
            .px(px(9.))
            .mb(px(4.))
            .flex_shrink_0()
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(ui::SIDE_HOVER))
            .child(crate::collaboration::button_icon().text_color(ui::SIDE_MUTED))
            .child("Team messages")
            .acts_on(self.spaces[index].id())
            .on_click(cx.listener(|shell, space: &EntityId, _, cx| {
                if shell.find(*space) == Some(shell.active) {
                    shell.open_messages(cx);
                }
            }))
    }

    pub(in crate::shell) fn board_button(
        &self,
        index: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let space = &self.spaces[index];
        let open = matches!(space.page, Page::Board(_));
        let name = if open {
            "Back to chats"
        } else {
            "Message board"
        };
        div()
            .id("talk")
            .debug_selector(|| "talk".into())
            .role(Role::Button)
            .aria_label(name)
            .tab_index(0)
            .focus_visible(|s| s.bg(ui::SIDE_SELECTED))
            .h(px(32.))
            .w_full()
            .px(px(9.))
            .mb(px(4.))
            .flex_shrink_0()
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(ui::SIDE_HOVER))
            .child(if open { glyph::BACK } else { glyph::BOARD }.draw(px(15.), ui::SIDE_MUTED))
            .child(name)
            .when(!open && space.glance.needs > 0, |s| {
                s.child(div().flex_1())
                    .child(badge("board-badge", space.glance.needs))
            })
            .acts_on(space.id())
            .on_click(cx.listener(|shell, space: &EntityId, window, cx| {
                if shell.find(*space) == Some(shell.active) {
                    shell.toggle_talk(window, cx);
                }
            }))
    }

    pub(in crate::shell) fn talk_column(&self, cx: &mut Context<Self>) -> Div {
        let lines = self.lines(cx);
        let count = lines.len();
        let rows = cx.processor(move |this, range: Range<usize>, _, cx| {
            let lines = lines.get(range).unwrap_or_default().iter();
            lines.map(|line| this.line(line, cx)).collect::<Vec<_>>()
        });
        div()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .child(uniform_list("talk-lines", count, rows).flex_1().min_h_0())
            .child(
                div()
                    .id("board-team")
                    .debug_selector(|| "board-team".into())
                    .role(Role::Button)
                    .aria_label("Board settings")
                    .tab_index(0)
                    .h(px(LINE))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(ui::SIDE_HOVER))
                    .focus_visible(|s| s.bg(ui::SIDE_SELECTED))
                    .child(glyph::SETTINGS.draw(px(14.), ui::SIDE_MUTED))
                    .child("Board settings")
                    .acts_on(self.spaces[self.active].id())
                    .on_click(cx.listener(|this, space: &EntityId, w, cx| {
                        if this.find(*space) == Some(this.active) {
                            this.open_team(w, cx);
                        }
                    })),
            )
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        let mut lines = vec![Line::Chat, Line::Needs, Line::Heading("Tasks")];
        let board = self.spaces[self.active].board.read(cx);
        let (open, closed) = board.state().map(tasks).unwrap_or_default();
        if open.is_empty() && closed.is_empty() {
            lines.push(Line::Hint("No tasks yet"));
        }
        lines.extend(open.into_iter().map(Line::Task));
        if !closed.is_empty() {
            lines.push(Line::Older(closed.len()));
            // The open thread keeps its row, so the list shows where you are.
            let here = |id: &TaskId| {
                self.spaces[self.active].page == Page::Board(Spot::At(Place::Task(*id)))
            };
            let closed = closed.into_iter().filter(|id| self.older || here(id));
            lines.extend(closed.map(Line::Task));
        }
        lines.push(Line::Heading("Agents"));
        lines.push(Line::Agent(None));
        let seats = board.team().seats.iter();
        lines.extend(seats.map(|seat| Line::Agent(Some(seat.name.clone()))));
        lines.extend(
            board
                .team()
                .cloud
                .iter()
                .filter(|seat| board.can_share_with(seat))
                .map(|seat| Line::Agent(Some(seat.name.clone()))),
        );
        lines
    }

    fn line(&self, line: &Line, cx: &Context<Self>) -> AnyElement {
        work::drew(Part::ThreadRow);
        let row = |id: ElementId, label: String, selected: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .aria_selected(selected)
                .tab_index(0)
                .focus_visible(|s| s.bg(rgba(0xffffff30)))
                .h(px(LINE))
                .w_full()
                .px(px(9.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(8.))
                .cursor_pointer()
                .map(|s| match selected {
                    true => s.bg(ui::SIDE_SELECTED),
                    false => s.hover(|s| s.bg(ui::SIDE_HOVER)),
                })
        };
        let quiet = |text: &'static str| {
            div()
                .h(px(LINE))
                .px(px(9.))
                .pb(px(5.))
                .flex()
                .items_end()
                .text_size(px(12.))
                .text_color(ui::SIDE_MUTED)
                .child(text)
        };
        let space = &self.spaces[self.active];
        let board = space.board.read(cx);
        match line {
            Line::Heading(text) => quiet(text)
                .font_weight(FontWeight::SEMIBOLD)
                .into_any_element(),
            Line::Hint(text) => quiet(text).into_any_element(),
            Line::Needs => {
                let needs: usize = self
                    .spaces
                    .iter()
                    .map(|space| space.glance.needs + space.waiting(cx).len())
                    .sum();
                let label = format!("Needs you, {needs}");
                row(
                    "needs".into(),
                    label,
                    self.spaces[self.active].page == Page::Board(Spot::Needs),
                )
                .debug_selector(|| "needs".into())
                .child(
                    svg()
                        .data(include_bytes!("../../../../../assets/status/waiting.svg"))
                        .size(px(14.))
                        .text_color(ui::SIDE_MUTED),
                )
                .child("Needs you")
                .child(div().flex_1())
                .when(needs > 0, |s| s.child(badge("needs-badge", needs)))
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, w, cx| this.show_talk(Spot::Needs, w, cx)))
                .into_any_element()
            }
            Line::Chat => {
                let here = Spot::At(Place::Main);
                row(
                    "chat-line".into(),
                    "main-chat".into(),
                    self.spaces[self.active].page == Page::Board(here),
                )
                .debug_selector(|| "chat-line".into())
                .child(
                    div()
                        .w(px(14.))
                        .text_center()
                        .text_color(ui::SIDE_MUTED)
                        .child("#"),
                )
                .child("Main chat")
                .acts_on(Fixed)
                .on_click(cx.listener(move |this, _, w, cx| this.show_talk(here, w, cx)))
                .into_any_element()
            }
            Line::Task(id) => {
                let (id, Some(task)) = (*id, board.task(*id)) else {
                    return Empty.into_any_element();
                };
                let running = |state: &State| state.running.contains(&Agent::Task(id));
                let working = board.state().is_some_and(running);
                let title = visible(&task.title).into_owned();
                let label = format!("{title}, {}", doing(board, id, task));
                let tip = SharedString::from(format!(
                    "{title} · {} · {}",
                    board.label(Agent::Task(id)),
                    doing(board, id, task)
                ));
                let spot = Spot::At(Place::Task(id));
                row(
                    ("task-line", id.0).into(),
                    label,
                    self.spaces[self.active].page == Page::Board(spot),
                )
                .debug_selector(move || format!("task-line-{id}"))
                .tooltip(Tip::view(tip))
                .when(!task.state.open(), |s| s.text_color(ui::SIDE_MUTED))
                .child(
                    div()
                        .w(px(14.))
                        .flex()
                        .justify_center()
                        .child(post::state_dot(task.state, working)),
                )
                .child(div().flex_1().min_w_0().truncate().child(title))
                .acts_on((space.id(), Serial(id.0 as usize)))
                .on_click(
                    cx.listener(|this, (space, Serial(id)): &(_, Serial), w, cx| {
                        if this.find(*space) == Some(this.active) {
                            let task = Place::Task(TaskId(*id as u64));
                            this.show_talk(Spot::At(task), w, cx);
                        }
                    }),
                )
                .into_any_element()
            }
            Line::Older(count) => {
                let open = self.older;
                row("older".into(), format!("Closed tasks, {count}"), false)
                    .debug_selector(|| "older-tasks".into())
                    .aria_expanded(open)
                    .text_size(px(12.))
                    .text_color(ui::SIDE_MUTED)
                    .child(
                        if open { glyph::OPEN } else { glyph::CLOSED }
                            .draw(px(14.), ui::SIDE_MUTED),
                    )
                    .child(format!("Closed ({count})"))
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.older = !this.older;
                        this.spaces[this.active]
                            .column
                            .update(cx, |_, cx| cx.notify());
                    }))
                    .into_any_element()
            }
            Line::Agent(seat) => self.agent_line(seat.as_deref(), row, cx),
        }
    }

    /// An agent and whether it works now. Its name opens its chat.
    fn agent_line(
        &self,
        seat: Option<&str>,
        row: impl Fn(ElementId, String, bool) -> Stateful<Div>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let board = self.spaces[self.active].board.read(cx);
        let state = board.state();
        let running = |who: &Agent| match (who, seat) {
            (Agent::Main, None) => true,
            (Agent::Task(id), Some(seat)) => board.task(*id).is_some_and(|t| t.seat == seat),
            _ => false,
        };
        let working = state.is_some_and(|state| state.running.iter().any(running));
        // The main agent has one chat. A seat has one for each task.
        let thread = match seat {
            None => state.and_then(|state| Some(state.main.as_ref()?.thread.clone())),
            Some(seat) => state.and_then(|state| {
                let mut tasks = state.tasks.values().rev();
                tasks.find_map(|task| (task.seat == seat).then(|| task.thread.clone()).flatten())
            }),
        };
        let team = board.team();
        if let Some(cloud) = team
            .cloud
            .iter()
            .find(|cloud| Some(cloud.name.as_str()) == seat)
        {
            let name = visible(&cloud.label()).into_owned();
            let selector = cloud.name.clone();
            let time = super::super::team::cloud::last_look(board.cloud_status(cloud));
            let label = format!("{name}, {time}");
            return row(
                ElementId::Name(format!("agent-{}", cloud.name).into()),
                label.clone(),
                false,
            )
            .debug_selector(move || format!("agent-{selector}"))
            .tooltip(Tip::view(SharedString::from(label)))
            .child(super::super::team::cloud::tile(cloud.maker, px(14.)))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .cursor_default()
            .tab_stop(false)
            .into_any_element();
        }
        let model = match seat {
            None => Some(&team.main),
            Some(name) => team.seats.iter().find(|seat| seat.name == name),
        };
        let Some(agent) = model else {
            return Empty.into_any_element();
        };
        let (name, model) = (agent.label(), models::name(&agent.model, cx));
        let now = if working { "working" } else { "idle" };
        let selector = seat.unwrap_or("main").to_owned();
        let label = format!("{name}, {model}, {now}");
        // The name needs the whole line.
        let tip = SharedString::from(format!("{name} · {model} · {now}"));
        let line = row(
            ElementId::Name(format!("agent-{selector}").into()),
            label,
            false,
        )
        .debug_selector(move || format!("agent-{selector}"))
        .tooltip(Tip::view(tip))
        .child(
            div()
                .w(px(14.))
                .flex()
                .justify_center()
                .child(logo::mark(agent.model.provider, px(14.))),
        )
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(post::dot(working));
        match thread {
            Some(thread) => line
                .acts_on(thread)
                .on_click(cx.listener(|this, thread: &String, w, cx| {
                    this.open_board_agent(thread, w, cx);
                }))
                .into_any_element(),
            None => line.cursor_default().tab_stop(false).into_any_element(),
        }
    }

    pub(in crate::shell) fn talk_content(
        &self,
        index: usize,
        spot: Spot,
        window: &Window,
    ) -> AnyElement {
        match spot {
            Spot::At(place) => self.spaces[index].places.get(&place).map_or_else(
                || Empty.into_any_element(),
                |channel| reusable(channel, window),
            ),
            Spot::Needs => reusable(&self.needs.pane, window),
        }
    }
}
