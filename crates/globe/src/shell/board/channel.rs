//! A persistent composer and a virtualized conversation for Main chat or a task.
use super::{
    Board, Place,
    actions::Actions,
    post,
    rows::{self, Answer, Row},
};
use crate::{
    chat::instructions::{Instruct, question},
    live::chunks::Body,
    models::{self, Catalog},
    press::{Fixed, Serial},
    text_size::TextSize,
    ui::{self, button},
    work::{self, Part},
};
use globe_engine::board::{Agent, Fact, TaskState};
use gpui::{prelude::*, *};
use gpui_component::input::{
    Enter, IndentInline, InputEvent, OutdentInline, Textarea, TextareaState,
};
mod composer;
mod header;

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
    Post(Place, u64),
    /// The real chat of an agent, by the id of its thread.
    Thread(String),
    Settings,
    Retry(globe_engine::board::TaskId),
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
    sending: Option<(String, String, Option<u64>)>,
    preview: Option<Preview>,
    approved: Option<Preview>,
    rows_dirty: bool,
    pub(super) rows: Vec<Row>,
    pub(super) list: ListState,
    pub(super) width: Pixels,
    pub(super) actions: Actions,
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

#[derive(Clone, PartialEq)]
struct Preview {
    text: String,
    reply: Option<u64>,
    team: globe_engine::board::Team,
    cloud: Option<globe_engine::board::CloudSeat>,
    memory: String,
}

impl Channel {
    pub(super) fn reset(&mut self, cx: &mut Context<Self>) {
        self.preview = None;
        self.approved = None;
        self.actions = Actions::default();
        self.bodies.clear();
        self.whole.clear();
        cx.notify();
    }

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
            preview: None,
            approved: None,
            rows_dirty: true,
            rows: Vec::new(),
            list,
            width: px(0.),
            actions: Actions::default(),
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

    pub(super) fn refresh_rows(&mut self, cx: &App) {
        if std::mem::take(&mut self.rows_dirty) {
            let rows = rows::rows(self.board.read(cx), self.place, &self.zone);
            relist(&self.list, &self.rows, &rows);
            self.rows = rows;
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Hidden conversations still need delivery acknowledgements, but can wait to lay out.
        self.rows_dirty = true;
        if self.actions.reply.is_some_and(|seq| {
            self.board
                .read(cx)
                .state()
                .and_then(|state| state.posts.get(&seq))
                .is_none_or(|post| post.removed)
        }) {
            self.actions.reply = None;
        }

        if let Some((id, text, reply)) = &self.sending
            && !self.board.read(cx).waits_for(id)
        {
            let refused = self.board.read(cx).refused();
            let refused = refused.and_then(|refused| refused.sent.as_ref());
            if refused.is_none_or(|(refused, _)| refused != id) {
                // A fresh post, even with identical words, needs its own review.
                self.approved = None;
                // It is on the board. What was typed after it stays.
                let draft = self.draft.read(cx).value();
                let rest = draft.strip_prefix(text.as_str()).unwrap_or(&draft);
                let rest = rest.trim_start().to_owned();
                self.draft
                    .update(cx, |draft, cx| draft.set_value(rest, window, cx));
                if self.actions.reply == *reply {
                    self.actions.reply = None;
                }
                self.typed(cx);
            }
            self.sending = None;
        }
        cx.notify();
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        let text = self.draft.read(cx).value().to_string();
        if self
            .preview
            .as_ref()
            .is_some_and(|preview| preview.text != text)
        {
            self.preview = None;
        }
        cx.emit(Typed(text));
        cx.notify();
    }

    fn can_write(&self, cx: &App) -> bool {
        let board = self.board.read(cx);
        if !board.online() {
            return false;
        }
        match self.place {
            Place::Main => board.state().is_some(),
            Place::Task(id) => board.task(id).is_some_and(|task| {
                task.state.open()
                    && task
                        .cloud
                        .as_ref()
                        .is_none_or(|seat| board.includes_cloud(seat) && board.can_share_with(seat))
            }),
        }
    }

    pub(super) fn retry(
        &mut self,
        id: globe_engine::board::TaskId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let request = format!("Please retry task T{id} and report the result.");
        let draft = self.draft.read(cx).value();
        if !draft.is_empty() || self.sending.is_some() {
            // Never replace a message that the user is composing.
            return false;
        }
        self.draft
            .update(cx, |field, cx| field.set_value(request, window, cx));
        self.typed(cx);
        self.actions.reply = Some(id.0);
        self.send(window, cx);
        true
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit(false, window, cx);
    }

    fn submit(&mut self, confirm: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft.read(cx).value().to_string();
        if self.sending.is_some() || text.trim().is_empty() || !self.can_write(cx) {
            return;
        }
        let board = self.board.read(cx);
        let mut team = board.active_team();
        if let Place::Task(id) = self.place
            && let Some(seat) = board.seat(Agent::Task(id))
            && !team.seats.contains(seat)
        {
            team.seats.push(seat.clone());
        }
        let preview = Preview {
            text: text.clone(),
            reply: self.actions.reply,
            team,
            cloud: match self.place {
                Place::Main => None,
                Place::Task(id) => board.cloud_seat(Agent::Task(id)).cloned(),
            },
            memory: board.memory().into(),
        };
        if self.approved.as_ref() != Some(&preview)
            && (!confirm || self.preview.as_ref() != Some(&preview))
        {
            self.preview = Some(preview);
            cx.notify();
            return;
        }
        self.preview = None;
        self.approved = Some(preview);
        self.focus(window, cx);
        let fact = Fact::Posted {
            task: match self.place {
                Place::Main => None,
                Place::Task(id) => Some(id),
            },
            text: text.clone(),
            needs_user: false,
            reply: self.actions.reply,
        };
        let id = self.board.update(cx, |board, cx| board.act(fact, cx));
        self.sending = Some((id, text, self.actions.reply));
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
        let is = |row: &Row| matches!(row, Row::Post(line) if line.seq == seq);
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
            Some(
                Fact::Reacted { post, .. } | Fact::Pinned { post, .. } | Fact::Removed { post },
            ) => {
                let listed_here = self
                    .rows
                    .iter()
                    .any(|row| matches!(row, Row::Post(line) if line.seq == *post));
                if listed_here { self.place } else { Place::Main }
            }
            _ => Place::Main,
        };
        (place == self.place).then(|| refused.why.clone())
    }

    /// What the chat says before anybody has written in it.
    fn empty(&self, cx: &Context<Self>) -> Div {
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
        let team = board.team();
        let cloud = team
            .cloud
            .iter()
            .filter(|seat| board.can_share_with(seat))
            .count();
        let seats = match team.seats.len() + cloud {
            0 => "Add named workers in Board settings to give the main agent a team.".into(),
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
            .child(
                div().flex().pt(px(4.)).child(
                    button("empty-team", "Board settings")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Go::Settings))),
                ),
            )
    }

    pub fn ask_about(&mut self, instructions: Vec<&'static str>, cx: &mut Context<Self>) {
        if self.instructions != instructions {
            self.instructions = instructions;
            cx.notify();
        }
    }
}

impl Render for Channel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_rows(cx);
        // The list borrows its layout state while drawing rows.
        self.width = self.list.viewport_bounds().size.width;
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
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape"
                    && (this.preview.take().is_some() || this.actions.reply.take().is_some())
                {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(self.header(cx))
            .child(
                ui::reading(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .children(self.pin_list(cx))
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
