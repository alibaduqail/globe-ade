//! "Needs you": every question, mention and permission that waits for the user,
//! from all spaces. A question can be answered here.
use super::{
    Board, Need, Place,
    channel::{options, relist},
    post::{self, MUTED},
    rows::{Answer, says},
    talk::Spot,
};
use crate::{
    chat::{Chat, State},
    live::chunks::Body,
    press::{Press, Serial},
    shell::{Shell, pane::Pane},
    work::{self, Part},
};
use globe_core::readable::visible;
use gpui::{prelude::*, *};
use jiff::tz::TimeZone;
use std::{collections::HashMap, rc::Rc};

/// How much a mention shows of the post that it is in.
const LINES: usize = 4;

#[derive(Clone, PartialEq)]
enum Item {
    /// The space that the next ones belong to.
    Space(EntityId),
    Question(Entity<Board>, u64, Answer),
    Mention(Entity<Board>, u64),
    Thread(Entity<Chat>),
}

pub(in crate::shell) struct NeedsPage {
    pub pane: Entity<Pane>,
    items: Vec<Item>,
    list: ListState,
    /// The posts drawn so far, cut into blocks. A post never changes.
    bodies: HashMap<(EntityId, u64), Rc<Body>>,
}

impl NeedsPage {
    pub fn new(pane: Entity<Pane>) -> Self {
        Self {
            pane,
            items: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            bodies: HashMap::new(),
        }
    }
}

impl Shell {
    fn waiting(&self, cx: &App) -> Vec<Item> {
        let mut items = Vec::new();
        for space in &self.spaces {
            items.push(Item::Space(space.id()));
            let head = items.len();
            let board = &space.board;
            let read = board.read(cx);
            items.extend(read.needs().into_iter().map(|need| match need {
                Need::Mention(seq) => Item::Mention(board.clone(), seq),
                Need::Question(seq) => {
                    let answer = read.answering(seq).map_or(Answer::Open, Answer::Sending);
                    Item::Question(board.clone(), seq, answer)
                }
            }));
            let threads = space.waiting(cx);
            items.extend(threads.map(|chat| Item::Thread(chat.clone())));
            if items.len() == head {
                items.pop();
            }
        }
        items
    }

    pub(in crate::shell) fn needs_page(
        &mut self,
        _: EntityId,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let items = self.waiting(cx);
        let page = &mut self.needs;
        relist(&page.list, &page.items, &items);
        page.items = items;
        let bar = div()
            .h(px(53.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgba(0xffffff13))
            .px(px(18.))
            .flex()
            .items_center()
            .text_size(px(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .child("Needs you");
        let page = div()
            .debug_selector(|| "needs-page".into())
            .size_full()
            .flex()
            .flex_col()
            .child(bar);
        if self.needs.items.is_empty() {
            return page
                .child(
                    div()
                        .debug_selector(|| "needs-empty".into())
                        .flex_1()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .max_w(px(560.))
                        .px(px(24.))
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Nothing needs you"),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(21.))
                                .text_color(rgb(0xc9c6d3))
                                .child(
                                    "Questions, mentions and chats that wait for a permission \
                                     show up here, from every space.",
                                ),
                        ),
                )
                .into_any_element();
        }
        let row = cx.processor(|this, index, window, cx| {
            work::drew(Part::MessageRow);
            this.need_row(index, window, cx)
        });
        page.child(
            list(self.needs.list.clone(), row)
                .flex_1()
                .min_h_0()
                .w_full(),
        )
        .into_any_element()
    }

    fn need_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(item) = self.needs.items.get(index).cloned() else {
            return Empty.into_any_element();
        };
        let line = div().w_full().px(px(18.)).pb(px(10.));
        match item {
            Item::Space(id) => {
                let Some(i) = self.find(id) else {
                    return Empty.into_any_element();
                };
                let project = &self.spaces[i].project;
                line.debug_selector(move || format!("needs-space-{i}"))
                    .pt(px(16.))
                    .pb(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(project.emblem(20.))
                    .child(div().min_w_0().truncate().child(project.name()))
                    .into_any_element()
            }
            Item::Thread(chat) => {
                let title = chat.read(cx).with_summary(|chat| chat.title.to_string());
                line.pt(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .child(
                        div()
                            .w(px(30.))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .child(crate::shell::status::Mark::Waiting.icon(px(16.), cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(visible(&title).into_owned()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(MUTED))
                                    .child("This chat waits for your answer"),
                            ),
                    )
                    .child(
                        post::small("need-thread", "Open chat")
                            .acts_on(chat.entity_id())
                            .on_click(cx.listener(|this, chat, w, cx| {
                                this.open_waiting(*chat, w, cx);
                            })),
                    )
                    .into_any_element()
            }
            Item::Mention(board, seq) => self.need_post(line, &board, seq, None, window, cx),
            Item::Question(board, seq, answer) => {
                self.need_post(line, &board, seq, Some(answer), window, cx)
            }
        }
    }

    /// A mention, or a question with its options.
    fn need_post(
        &mut self,
        line: Div,
        board: &Entity<Board>,
        seq: u64,
        answer: Option<Answer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = board.entity_id();
        let read = board.read(cx);
        let Some(entry) = read.state().and_then(|s| s.posts.get(&seq)).cloned() else {
            return Empty.into_any_element();
        };
        let (text, choices) = match answer {
            Some(_) => post::asked(read, seq, &entry.fact),
            None => (says(&entry.fact).unwrap_or_default().to_owned(), Vec::new()),
        };
        let (place, name) = match entry.task.and_then(|id| read.task(id).map(|t| (id, t))) {
            Some((id, task)) => (Place::Task(id), visible(&task.title).into_owned()),
            None => (Place::Main, "#main-chat".to_owned()),
        };
        let body = self.needs.bodies.entry((id, seq));
        let body = body.or_insert_with(|| post::cut(entry.by, &text)).clone();
        let start = post::start(&body);
        let words = post::blocks(format!("need-{id}-{seq}"), &body, start, window, cx);
        // A question has to be read to be answered. The report around a mention
        // can be long, and is read in its thread.
        let lines: usize = (0..start).map(|i| body.row(i).lines as usize).sum();
        let bytes: usize = (0..start).map(|i| body.bytes(i)).sum();
        let short = lines <= LINES && bytes <= LINES * 60;
        let words = words.when(answer.is_none(), |words| {
            words.max_h(px(21. * LINES as f32))
        });
        let cut = start < body.len() || answer.is_none() && !short;
        let open = match (place, cut) {
            (_, true) => "Read the rest",
            (Place::Main, _) => "Open in #main-chat",
            (Place::Task(_), _) => "Open its thread",
        };
        let open = post::small("need-open", open)
            .debug_selector(move || format!("need-open-{seq}"))
            .h(px(28.))
            // Not one of the answers beside it.
            .bg(transparent_black())
            .text_color(rgb(MUTED))
            .when(answer.is_none(), |s| s.ml(px(-10.)))
            .acts_on((id, Serial(seq as usize)))
            .on_click(
                cx.listener(move |this, (board, _): &(EntityId, Serial), w, cx| {
                    let mut spaces = this.spaces.iter();
                    if let Some(i) = spaces.position(|s| s.board.entity_id() == *board) {
                        this.turn_talk(i, Spot::At(place), w, cx);
                    }
                }),
            );
        let buttons = match answer {
            Some(answer) => options(board, seq, &choices, answer, cx),
            None => div().flex().pt(px(3.)),
        };
        let content = div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(words)
            .child(buttons.child(open));
        let aside = div()
            .min_w_0()
            .truncate()
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(name);
        line.debug_selector(move || format!("need-{seq}"))
            .child(post::signed(
                board.read(cx),
                &entry,
                post::when(entry.at_ms, &TimeZone::system()),
                Some(aside),
                content.into_any_element(),
                cx,
            ))
            .into_any_element()
    }

    fn open_waiting(&mut self, chat: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let holds = |space: &crate::shell::Space| {
            let mut threads = space.threads.iter();
            threads.any(|thread| thread.entity_id() == chat)
        };
        if let Some(i) = self.spaces.iter().position(holds) {
            self.turn_talk(i, Spot::Needs, window, cx);
            self.select_thread(chat, window, cx);
        }
    }
}

impl crate::shell::Space {
    /// The chats that can't go on without the user.
    pub(super) fn waiting(&self, cx: &App) -> impl Iterator<Item = &Entity<Chat>> {
        self.threads.iter().filter(|thread| {
            let chat = thread.read(cx);
            chat.with_summary(|chat| chat.state == State::Waiting && !chat.archived)
        })
    }
}
