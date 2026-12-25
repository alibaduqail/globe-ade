//! One place on the board: `#main-chat`, or the thread of a task. Main Chat and
//! the panel beside a chat show the same view, so a draft is there in both.
use super::{
    Board, Place, post,
    rows::{self, Answer, Row},
};
use crate::{
    chat::instructions::{Instruct, question},
    glyph,
    live::chunks::Body,
    models::{self, Catalog},
    press::{Fixed, Press, Serial},
    text_size::TextSize,
    ui::{self, button},
    work::{self, Part},
};
use globe_engine::board::{Agent, Fact, TaskState};
use gpui::{prelude::*, *};
use gpui_component::input::{
    Enter, IndentInline, InputEvent, OutdentInline, Textarea, TextareaState,
};
use jiff::tz::TimeZone;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

/// Where the user wants to go from here.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::shell) enum Go {
    /// From a task to the list or the chat it came from.
    Back,
    To(Place),
    /// The real chat of an agent, by the id of its thread.
    Thread(String),
}

impl EventEmitter<Go> for Channel {}
impl EventEmitter<Instruct> for Channel {}

/// The unsent text, after each change of it.
pub(super) struct Typed(pub String);

impl EventEmitter<Typed> for Channel {}

pub(in crate::shell) struct Channel {
    pub(super) place: Place,
    pub(super) board: Entity<Board>,
    draft: Entity<TextareaState>,
    /// The post on its way to the host. Its text stays in the draft until then.
    sending: Option<(String, String)>,
    pub(super) rows: Vec<Row>,
    list: ListState,
    /// The long posts that show all of their text.
    pub(super) whole: HashSet<u64>,
    /// The posts drawn so far, cut into blocks. A post never changes.
    pub(super) bodies: HashMap<u64, Rc<Body>>,
    pub(super) zone: TimeZone,
    /// The user pressed "Drop task" and hasn't confirmed it.
    asks_to_drop: bool,
    /// The project's files for agents, while the user hasn't said whether they
    /// count. Many users only ever write here.
    instructions: Vec<&'static str>,
}

impl Channel {
    pub fn new(
        board: Entity<Board>,
        place: Place,
        unsent: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = Self::reader(board.read(cx), place);
        let end = unsent.len();
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder(format!("Message {name}"))
                .default_value(unsent)
        });
        draft.update(cx, |draft, cx| draft.set_selected_range(end..end, cx));
        cx.subscribe_in(
            &draft,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                InputEvent::Change => this.typed(cx),
                _ => {}
            },
        )
        .detach();
        cx.observe_in(&board, window, |this, _, window, cx| this.sync(window, cx))
            .detach();
        cx.observe_global::<Catalog>(|_, cx| cx.notify()).detach();
        cx.observe_global::<TextSize>(|this, _| this.list.remeasure())
            .detach();
        // A chat fills from the bottom. A thread starts with its prompt.
        let from = match place {
            Place::Main => ListAlignment::Bottom,
            Place::Task(_) => ListAlignment::Top,
        };
        let list = ListState::new(0, from, px(200.));
        list.set_follow_mode(FollowMode::Tail);
        let mut this = Self {
            place,
            board,
            draft,
            sending: None,
            rows: Vec::new(),
            list,
            whole: HashSet::new(),
            bodies: HashMap::new(),
            zone: TimeZone::system(),
            asks_to_drop: false,
            instructions: Vec::new(),
        };
        this.sync(window, cx);
        this
    }

    /// The agent that reads what is written here.
    fn reader(board: &Board, place: Place) -> String {
        match place {
            // Its next turn runs as the team has it now.
            Place::Main => board.team().main.label(),
            Place::Task(id) => board.label(Agent::Task(id)),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft.focus_handle(cx).focus(window, cx);
    }

    #[cfg(test)]
    pub(super) fn draft(&self, cx: &App) -> SharedString {
        self.draft.read(cx).value()
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = rows::rows(self.board.read(cx), self.place, &self.zone);
        relist(&self.list, &self.rows, &rows);
        self.rows = rows;

        if let Some((id, text)) = &self.sending
            && !self.board.read(cx).waits_for(id)
        {
            let refused = self.board.read(cx).refused();
            let refused = refused.and_then(|refused| refused.sent.as_ref());
            if refused.is_none_or(|(refused, _)| refused != id) {
                // It is on the board. What was typed after it stays.
                let draft = self.draft.read(cx).value();
                let rest = draft.strip_prefix(text.as_str()).unwrap_or(&draft);
                let rest = rest.trim_start().to_owned();
                self.draft
                    .update(cx, |draft, cx| draft.set_value(rest, window, cx));
                self.typed(cx);
            }
            self.sending = None;
        }
        cx.notify();
    }

    fn typed(&self, cx: &mut Context<Self>) {
        cx.emit(Typed(self.draft.read(cx).value().to_string()));
        cx.notify();
    }

    fn can_write(&self, cx: &App) -> bool {
        let board = self.board.read(cx);
        match self.place {
            Place::Main => board.state().is_some(),
            Place::Task(id) => board.task(id).is_some_and(|task| task.state.open()),
        }
    }

    fn send(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft.read(cx).value().to_string();
        if self.sending.is_some() || text.trim().is_empty() || !self.can_write(cx) {
            return;
        }
        let fact = Fact::Posted {
            task: match self.place {
                Place::Main => None,
                Place::Task(id) => Some(id),
            },
            text: text.clone(),
            needs_user: false,
            reply: None,
        };
        let id = self.board.update(cx, |board, cx| board.act(fact, cx));
        self.sending = Some((id, text));
        self.list.scroll_to_end();
        cx.notify();
    }

    fn drop_task(&mut self, cx: &mut Context<Self>) {
        self.asks_to_drop = false;
        if let Place::Task(task) = self.place {
            let fact = Fact::Moved {
                task,
                to: TaskState::Dropped,
                text: String::new(),
                needs_user: false,
            };
            self.board.update(cx, |board, cx| board.act(fact, cx));
        }
        cx.notify();
    }

    pub(super) fn show_whole(&mut self, seq: u64, cx: &mut Context<Self>) {
        if !self.whole.remove(&seq) {
            self.whole.insert(seq);
        }
        let is = |row: &Row| matches!(row, Row::Post { seq: at, .. } | Row::Question { seq: at, .. } if *at == seq);
        if let Some(at) = self.rows.iter().position(is) {
            self.list.remeasure_items(at..at + 1);
        }
        cx.notify();
    }

    /// Why the host didn't do what was asked here.
    fn refusal(&self, cx: &App) -> Option<String> {
        let refused = self.board.read(cx).refused()?;
        let place = match refused.sent.as_ref().map(|(_, fact)| fact) {
            Some(Fact::Posted { task, .. }) => task.map_or(Place::Main, Place::Task),
            Some(Fact::Moved { task, .. }) => Place::Task(*task),
            _ => Place::Main,
        };
        (place == self.place).then(|| refused.why.clone())
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let bar = div()
            .flex_shrink_0()
            .border_b_1()
            .border_color(ui::BORDER)
            .px(px(18.))
            .flex();
        let board = self.board.read(cx);
        let id = match self.place {
            Place::Task(id) => id,
            Place::Main => {
                let running =
                    |state: &globe_engine::board::State| state.running.contains(&Agent::Main);
                let working = board.state().is_some_and(running);
                let model = models::name(&board.team().main.model, cx);
                return bar
                    .h(ui::HEADER)
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child("# main-chat"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "main-status".into())
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(ui::MUTED)
                            .child(post::dot(working))
                            .child(post::who(board, Agent::Main))
                            .child(div().flex_shrink_0().child(format!(
                                "· {model} · {}",
                                if working { "working" } else { "idle" }
                            ))),
                    );
            }
        };
        let Some(task) = board.task(id) else {
            return bar.h(ui::HEADER);
        };
        let title = globe_core::readable::visible(&task.title).into_owned();
        let open = task.state.open();
        let working = board
            .state()
            .is_some_and(|state| state.running.contains(&Agent::Task(id)));
        let name = Self::reader(board, self.place);
        let actions = if self.asks_to_drop && open {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(ui::WARNING)
                        .child(format!(
                            "{name} gets no more turns for it. Its branch stays."
                        )),
                )
                .child(
                    button("drop-yes", "Drop it")
                        .small()
                        .danger()
                        .acts_on(Serial(id.0 as usize))
                        .on_click(cx.listener(|this, _, _, cx| this.drop_task(cx))),
                )
                .child(
                    button("drop-no", "Keep it")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.asks_to_drop = false;
                            cx.notify();
                        })),
                )
        } else {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .child(
                    // The buttons go below before the agent's name is cut.
                    div()
                        .flex_auto()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(ui::MUTED)
                        .child(post::state_dot(task.state, working))
                        .child(
                            div()
                                .debug_selector(|| "task-state".into())
                                .min_w_0()
                                .flex()
                                .gap(px(6.))
                                .child(post::who(board, Agent::Task(id)))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .child(format!("· {}", rows::doing(task))),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .when_some(task.thread.clone(), |row, thread| {
                            row.child(
                                button("open-task-chat", "Open chat")
                                    .small()
                                    .acts_on(thread)
                                    .on_click(cx.listener(|_, thread: &String, _, cx| {
                                        cx.emit(Go::Thread(thread.clone()));
                                    })),
                            )
                        })
                        .when(open, |row| {
                            let dropping = board.dropping(id);
                            row.child(
                                button(
                                    "drop-task",
                                    if dropping { "Dropping…" } else { "Drop task" },
                                )
                                .small()
                                .when(dropping, |button| button.off("The task is being dropped"))
                                .acts_on(Serial(id.0 as usize))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.asks_to_drop = true;
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                )
        };
        let branch = task.place.as_ref().map(|(branch, _)| {
            let branch = globe_core::readable::visible(branch).into_owned();
            div()
                .debug_selector(|| "task-branch".into())
                .truncate()
                .text_size(px(12.))
                .text_color(ui::MUTED)
                .child(format!("On branch {branch}"))
        });
        bar.flex_col()
            .gap(px(7.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        button("task-back", "Back")
                            .small()
                            .quiet()
                            .icon(glyph::BACK)
                            .acts_on(Fixed)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Go::Back))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "task-title".into())
                            .flex_1()
                            .min_w_0()
                            .line_clamp(2)
                            .pt(px(2.))
                            .text_size(px(14.))
                            .line_height(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            )
            .children(branch)
            .child(actions)
    }

    /// What the chat says before anybody has written in it.
    fn empty(&self, cx: &App) -> Div {
        let centered = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .justify_center()
            .px(px(24.))
            .gap(px(8.));
        let board = self.board.read(cx);
        if board.state().is_none() {
            // The host may not be able to read it at all.
            let why = board.refused().filter(|refused| refused.sent.is_none());
            let words = why.map_or("Reading the board…".into(), |refused| refused.why.clone());
            return centered.items_center().child(
                div()
                    .debug_selector(|| "board-loading".into())
                    .text_size(ui::pt(13.))
                    .text_color(ui::MUTED)
                    .child(words),
            );
        }
        let main = &board.team().main;
        let (name, model) = (main.label(), models::name(&main.model, cx));
        let seats = match board.team().seats.len() {
            0 => "It has no sub-agents yet. Add some in the space’s profile.".into(),
            1 => "It can give work to 1 sub-agent, and reports back here.".to_owned(),
            count => format!("It can give work to {count} sub-agents, and reports back here."),
        };
        centered
            .debug_selector(|| "board-empty".into())
            .max_w(px(560.))
            .child(
                div()
                    .text_size(ui::pt(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Tell {name} what you want done")),
            )
            .child(
                div()
                    .text_size(ui::pt(14.))
                    .line_height(ui::pt(21.))
                    .text_color(ui::TEXT)
                    .child(format!(
                        "It runs this space’s work. {model} answers your first message."
                    )),
            )
            .child(
                div()
                    .text_size(ui::pt(13.))
                    .line_height(ui::pt(20.))
                    .text_color(ui::MUTED)
                    .child(seats),
            )
    }

    pub fn ask_about(&mut self, instructions: Vec<&'static str>, cx: &mut Context<Self>) {
        if self.instructions != instructions {
            self.instructions = instructions;
            cx.notify();
        }
    }

    fn composer(&mut self, cx: &mut Context<Self>) -> Div {
        let foot = div()
            .flex_shrink_0()
            .px(px(16.))
            .pb(px(16.))
            .pt(px(4.))
            .flex()
            .flex_col()
            .gap(px(8.));
        let note = |id: &'static str, text: String| {
            div()
                .debug_selector(move || id.into())
                .text_size(ui::pt(12.))
                .line_height(ui::pt(17.))
                .text_color(ui::MUTED)
                .child(text)
        };
        let refused = self.refusal(cx).map(|why| {
            div()
                .id("board-refused")
                .debug_selector(|| "board-refused".into())
                .role(Role::Status)
                .max_h(px(68.))
                .overflow_y_scroll()
                .text_size(ui::pt(13.))
                .text_color(ui::DANGER)
                .child(why)
        });
        let board = self.board.read(cx);
        if let Place::Task(id) = self.place
            && let Some(task) = board.task(id)
            && !task.state.open()
        {
            let how = rows::state_name(task.state).to_lowercase();
            return foot.children(refused).child(note(
                "task-closed",
                format!(
                    "This task is {how}, so nobody reads it any more. Write in Main Chat instead."
                ),
            ));
        }
        let paused = board.state().is_some_and(|state| state.paused) && self.place == Place::Main;
        let typed = !self.draft.read(cx).value().trim().is_empty();
        let sending = self.sending.is_some();
        let ready = typed && !sending && self.can_write(cx);
        let name = Self::reader(board, self.place);
        let send = div()
            .id("board-send")
            .debug_selector(|| "board-send".into())
            .role(Role::Button)
            .aria_label("Send")
            .tab_index(0)
            .focus_visible(|s| s.border_2().border_color(white()))
            .size(ui::pt(28.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(ui::ACCENT)
            .when(!ready, |button| button.opacity(0.35))
            .when(ready, |button| {
                button.cursor_pointer().hover(|button| button.opacity(0.85))
            })
            .child(
                svg()
                    .data(crate::chat::composer::ARROW)
                    .size(ui::pt(14.))
                    .text_color(ui::ON_ACCENT),
            )
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, w, cx| this.send(w, cx)));
        let instructions = (!self.instructions.is_empty()).then(|| {
            let answer = cx.listener(|_, answer: &bool, _, cx| cx.emit(Instruct(*answer)));
            let note = " Your answer counts for every agent of the space. A Codex thread keeps what it started with.";
            question(&self.instructions, note, None, answer)
        });
        foot.children(refused)
            .children(instructions)
            .when(paused, |foot| {
                foot.child(note(
                    "board-paused",
                    "Paused. No agent starts a turn until you write something.".into(),
                ))
            })
            .child(
                div()
                    .debug_selector(|| "board-composer".into())
                    // The text box passes on the Enter that sends.
                    .on_action(|_: &Enter, _, _| {})
                    // Tab leaves the box, as in any chat.
                    .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                        cx.stop_propagation();
                        window.focus_next(cx);
                    }))
                    .capture_action(cx.listener(|_, _: &OutdentInline, window, cx| {
                        cx.stop_propagation();
                        window.focus_prev(cx);
                    }))
                    .flex()
                    .items_end()
                    .gap(px(10.))
                    .border_1()
                    .border_color(ui::BORDER)
                    .rounded(px(14.))
                    .bg(ui::RAISED)
                    .pl(px(12.))
                    .pr(px(9.))
                    .py(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pb(px(2.))
                            .when(sending, |text| text.opacity(0.55))
                            .child(
                                Textarea::new(&self.draft)
                                    .appearance(false)
                                    .bordered(false)
                                    .aria_label(format!("Message {name}"))
                                    .w_full()
                                    .text_size(ui::pt(14.)),
                            ),
                    )
                    .child(send),
            )
    }
}

impl Render for Channel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.rows.is_empty() {
            self.empty(cx).into_any_element()
        } else {
            let row = cx.processor(|this, index, window, cx| {
                work::drew(Part::MessageRow);
                this.row(index, window, cx)
            });
            list(self.list.clone(), row)
                .flex_1()
                .min_h_0()
                .w_full()
                .into_any_element()
        };
        div()
            .debug_selector(|| match self.place {
                Place::Main => "main-chat".into(),
                Place::Task(_) => "task-thread".into(),
            })
            .size_full()
            .flex()
            .flex_col()
            .child(self.header(cx))
            .child(
                ui::reading(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(body)
                        .child(self.composer(cx)),
                )
                .into_any_element(),
            )
    }
}

/// Lays out again only the rows that changed.
pub(super) fn relist<T: PartialEq>(list: &ListState, old: &[T], new: &[T]) {
    let same = |(a, b): &(&T, &T)| a == b;
    let head = old.iter().zip(new).take_while(same).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev());
    let tail = tail.take_while(same).count();
    if head < old.len().max(new.len()) {
        list.splice(head..old.len() - tail, new.len() - tail - head);
    }
}

/// The options of a question, and what the user chose.
pub(super) fn options(board: &Entity<Board>, seq: u64, options: &[String], answer: Answer) -> Div {
    let row = div().flex().flex_wrap().gap(px(7.)).pt(px(3.));
    row.children(options.iter().enumerate().map(|(i, option)| {
        let text = globe_core::readable::visible(option).into_owned();
        let picked = matches!(answer, Answer::Chosen(at) | Answer::Sending(at) if at == i);
        let label = match (picked, answer) {
            (true, Answer::Sending(_)) => format!("{text}…"),
            _ => text.clone(),
        };
        let button = button(SharedString::from(format!("answer-{seq}-{i}")), label);
        if answer != Answer::Open {
            let why = match picked {
                true => "You chose this",
                false => "This was not chosen",
            };
            return button
                .when(picked, |b| b.border_color(ui::ASKS).text_color(ui::STRONG))
                .off(why)
                .into_any_element();
        }
        let board = board.downgrade();
        button
            .when(i == 0, |b| b.main())
            .acts_on(((board.entity_id(), Serial(seq as usize)), text))
            .on_click(move |((_, Serial(seq)), _), _, cx| {
                let _ = board.update(cx, |board, cx| board.answer(*seq as u64, i, cx));
            })
            .into_any_element()
    }))
}
