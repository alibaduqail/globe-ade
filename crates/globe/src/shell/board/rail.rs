//! The sidebar and the card of Main Chat. On the left is a box for each space,
//! and beside it what the chosen space has: its chat, its tasks and its agents.
use super::{Place, Spot, post, rows::doing};
use crate::{
    chat::{self, State as ChatState},
    glyph, logo, models,
    press::{Fixed, Press, Serial},
    shell::{SIDEBAR_TOP, Shell, pane::reusable},
    ui::{self, Tip},
    work::{self, Part},
};
use globe_core::readable::visible;
use globe_engine::board::{Agent, State, TaskId};
use gpui::{prelude::*, *};
use std::{ops::Range, rc::Rc};

const BOX: f32 = 34.;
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
    pub(in crate::shell) fn talk_sidebar(
        &self,
        size: Size<Pixels>,
        window: &Window,
    ) -> Stateful<Div> {
        div()
            .id("talk-panel")
            .debug_selector(|| "sidebar".into())
            .absolute()
            .top_0()
            .left_0()
            .w(size.width)
            .h_full()
            .pl(px(9.))
            .pr(px(12.))
            .pt(SIDEBAR_TOP)
            .pb(px(4.))
            .text_size(px(14.))
            .child(reusable(&self.talk_side, window))
    }

    pub(in crate::shell) fn talk_column(
        &mut self,
        _: EntityId,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let space = &self.spaces[self.active];
        let lines = Rc::new(self.lines(cx));
        let boxes = cx.processor(|this, range: Range<usize>, _, cx| {
            range.map(|i| this.space_box(i, cx)).collect::<Vec<_>>()
        });
        let shown = lines.clone();
        let rows = cx.processor(move |this, range: Range<usize>, _, cx| {
            let lines = shown.get(range).unwrap_or_default().iter();
            lines.map(|line| this.line(line, cx)).collect::<Vec<_>>()
        });
        div()
            .size_full()
            .flex()
            .gap(px(8.))
            .child(
                uniform_list("space-boxes", self.own_spaces(), boxes)
                    .w(px(BOX + 6.))
                    .flex_shrink_0()
                    .h_full(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .debug_selector(|| "talk-space".into())
                            .h(px(34.))
                            .mb(px(3.))
                            .px(px(9.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(space.project.name()),
                            ),
                    )
                    .children(self.unread_notes(self.active, cx))
                    .children(self.host_note(cx))
                    .child(
                        uniform_list("talk-lines", lines.len(), rows)
                            .flex_1()
                            .min_h_0(),
                    ),
            )
            .into_any_element()
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        let mut lines = vec![Line::Needs, Line::Chat, Line::Heading("Threads")];
        let board = self.spaces[self.active].board.read(cx);
        let (open, closed) = board.state().map(tasks).unwrap_or_default();
        if open.is_empty() && closed.is_empty() {
            lines.push(Line::Hint("No tasks yet"));
        }
        lines.extend(open.into_iter().map(Line::Task));
        if !closed.is_empty() {
            lines.push(Line::Older(closed.len()));
            // The open thread keeps its row, so the list shows where you are.
            let here = |id: &TaskId| self.talk == Some(Spot::At(Place::Task(*id)));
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
                .filter(|seat| {
                    board
                        .cloud_status(&seat.assistant)
                        .map_or(!board.cloud_online, |status| !status.removing)
                })
                .map(|seat| Line::Agent(Some(seat.name.clone()))),
        );
        lines
    }

    fn space_box(&self, i: usize, cx: &Context<Self>) -> AnyElement {
        let Some(space) = self.spaces.get(i) else {
            return Empty.into_any_element();
        };
        work::drew(Part::ThreadRow);
        let selected = i == self.active;
        let needs = space.needs(cx);
        let name = space.project.name();
        let tip = SharedString::from(match needs {
            0 => name,
            needs => format!("{name} · {needs} for you"),
        });
        div()
            .h(px(BOX + 10.))
            .w_full()
            .relative()
            .flex()
            .items_center()
            .child(
                div()
                    .id(("space-box", space.id()))
                    .debug_selector(move || format!("space-box-{i}"))
                    .role(Role::Button)
                    .aria_selected(selected)
                    .aria_label(tip.clone())
                    .tooltip(Tip::view(tip))
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(ui::ACCENT))
                    .relative()
                    .p(px(2.))
                    .rounded(px(12.))
                    .border_2()
                    .border_color(if selected {
                        white()
                    } else {
                        transparent_black()
                    })
                    .cursor_pointer()
                    .when(!selected, |s| s.opacity(0.78).hover(|s| s.opacity(1.)))
                    .child(space.project.emblem(BOX - 8.))
                    .acts_on(space.id())
                    .on_click(cx.listener(|this, id, w, cx| {
                        let Some(i) = this.find(*id) else { return };
                        if i == this.active {
                            this.show_talk(Spot::At(Place::Main), w, cx);
                        } else {
                            this.turn_to(i, w, cx);
                        }
                    })),
            )
            // After the box, whose ring would cross it.
            .when(needs > 0, |s| {
                s.child(
                    badge("space-box-badge", needs)
                        .absolute()
                        .top(px(1.))
                        .left(px(BOX - 10.)),
                )
            })
            .into_any_element()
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
                let needs: usize = self.spaces.iter().map(|space| space.needs(cx)).sum();
                let label = format!("Needs you, {needs}");
                row("needs".into(), label, self.talk == Some(Spot::Needs))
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
                    self.talk == Some(here),
                )
                .debug_selector(|| "chat-line".into())
                .child(
                    div()
                        .w(px(14.))
                        .text_center()
                        .text_color(ui::SIDE_MUTED)
                        .child("#"),
                )
                .child("main-chat")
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
                row(("task-line", id.0).into(), label, self.talk == Some(spot))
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
                        cx.notify();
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
            let name = cloud.label();
            let time = super::super::team::cloud::last_look(board.cloud_status(&cloud.assistant));
            let label = format!("{name}, {time}");
            return row(
                ElementId::Name(format!("agent-{}", cloud.name).into()),
                label.clone(),
                false,
            )
            .h(px(40.))
            .tooltip(Tip::view(SharedString::from(label)))
            .child(logo::cloud(cloud.maker, px(14.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().child(name))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(ui::MUTED)
                            .truncate()
                            .child(time),
                    ),
            )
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
                    this.open_agent(thread, w, cx);
                }))
                .into_any_element(),
            None => line.cursor_default().tab_stop(false).into_any_element(),
        }
    }

    pub(in crate::shell) fn talk_content(
        &mut self,
        spot: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match spot {
            Spot::At(place) => {
                let channel = self.channel(self.active, place, window, cx);
                reusable(&channel, window)
            }
            Spot::Needs => reusable(&self.needs.pane, window),
        }
    }
}
