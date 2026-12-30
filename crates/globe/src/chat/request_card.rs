//! What a request says, as the card draws it. It is put together once for each
//! request, because the card is drawn for every key typed under it.
use super::{Chat, questions::Fields};
use crate::{
    live::pieces,
    plan,
    readable::Piece,
    ui::{self, Shade},
    work::{self, Part},
};
use globe_core::{
    reach::{self, Existing, Reach},
    readable::{self, Tone, unmistakable},
    session::{Ask, Grant, Question, Request, RequestId, Why},
};
use globe_engine::thread::Thread;
use gpui::{prelude::*, *};
use serde_json::Value;
use std::{cell::Cell, ops::Range, path::Path, rc::Rc};

/// From this many characters on, only the rows in view are drawn.
const LONG: usize = 20_000;

/// Providers may withdraw and reissue the same id before the next frame.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct RequestKey {
    pub id: RequestId,
    opened_at: u64,
}

impl RequestKey {
    fn new(request: &Request) -> Self {
        Self {
            id: request.id.clone(),
            opened_at: request.opened_at,
        }
    }

    pub(super) fn current(thread: &Thread) -> Option<Self> {
        thread.record().session.requests().first().map(Self::new)
    }

    pub(super) fn matches(&self, request: &Request) -> bool {
        self.opened_at == request.opened_at && self.id == request.id
    }
}

pub(super) struct Card {
    pub request: RequestKey,
    pub body: Body,
    pub read: Rc<Cell<Read>>,
    /// Waits for the disk to say what the request would reach. Until then it
    /// can't be allowed.
    looking: Option<Task<()>>,
}

/// How far the card has been in view. Painting writes it.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Read {
    /// Before the first frame. It looks as if all of it fits, so that a short
    /// request doesn't flash, and it takes no answer.
    #[default]
    Unknown,
    /// Some of it has yet to be in view.
    Partly,
    ToTheEnd,
}

pub(super) enum Body {
    Permission {
        /// The question in the title, for a screen reader.
        asks: SharedString,
        rows: Rc<[Row]>,
        scroll: Scroll,
        /// The agent offers to stop asking.
        offers: bool,
        /// It is about a plan, so its buttons begin the work or go on planning.
        plan: bool,
    },
    Question {
        questions: Rc<[Question]>,
        scroll: ScrollHandle,
        form: Option<Box<Fields>>,
    },
}

/// Where the card is scrolled to.
#[derive(Clone)]
pub(super) enum Scroll {
    Whole(ScrollHandle),
    /// For a long request, which draws only what is in view.
    Rows(ListState),
}

impl Chat {
    /// The rows of a long request were measured for another text size.
    pub(super) fn resize_card(&self) {
        if let Some(Card {
            body:
                Body::Permission {
                    scroll: Scroll::Rows(list),
                    ..
                },
            ..
        }) = &self.card
        {
            list.remeasure();
        }
    }
}

impl Scroll {
    /// Moves by less than a screen, `on` or back, so that no line goes by unseen.
    /// Returns whether there is more than one screen.
    fn page(&self, on: bool) -> bool {
        let step = |shown: Pixels| {
            let step = (shown - px(24.)).max(shown / 2.);
            if on { step } else { -step }
        };
        match self {
            Self::Whole(handle) => return ui::page(handle, step(handle.bounds().size.height)),
            Self::Rows(list) => list.scroll_by(step(list.viewport_bounds().size.height)),
        }
        true
    }
}

/// One line or block of a permission request.
pub(super) enum Row {
    /// A sentence, with a name in it that is set as code.
    Title(SharedString, Option<Range<usize>>),
    Says(SharedString, Shade),
    /// Part of a block, and whether it goes on with the row before.
    Piece(Piece, bool),
    /// A line of a plan.
    Plan(plan::Line),
    /// The line above what "Allow for session" covers.
    Offer(SharedString),
    Grant(SharedString, Option<SharedString>),
}

/// The words of a title around the name of what it is about.
fn title(verb: &str, name: Option<&str>) -> Row {
    let Some(name) = name else {
        return Row::Title(format!("{verb}?").into(), None);
    };
    let name = unmistakable(name, Tone::File);
    let start = verb.len() + 1;
    let place = start..start + name.len();
    Row::Title(format!("{verb} {name}?").into(), Some(place))
}

/// A path as the card names it, on one line.
fn named(path: &Path) -> String {
    let path = readable::visible(&ui::path(path)).replace('\n', "\\n");
    unmistakable(&path, Tone::File)
}

/// What the disk says about a request.
fn notes(reach: &Reach, folder: &Path) -> Vec<Row> {
    let mut rows = Vec::new();
    match reach.existing {
        Some(Existing::Lines(0)) => {
            rows.push(Row::Says("The file is there, and empty.".into(), ui::MUTED));
        }
        Some(Existing::Lines(n)) => {
            let lines = if n == 1 { "line" } else { "lines" };
            let words = format!("The {n} {lines} in it now will be lost.");
            rows.push(Row::Says(words.into(), ui::WARNING));
        }
        Some(Existing::Size(bytes)) => {
            let words = format!(
                "What is in it now ({} KB) will be lost.",
                bytes.div_ceil(1000)
            );
            rows.push(Row::Says(words.into(), ui::WARNING));
        }
        Some(Existing::Nothing) | None => {}
    }
    for place in &reach.places {
        let leads = named(&place.real);
        let shown = named(
            Path::new(&place.named)
                .strip_prefix(folder)
                .unwrap_or(Path::new(&place.named)),
        );
        let (words, shade) = match (place.linked, place.outside) {
            (true, true) => (
                format!("{shown} leads through a link to {leads}, outside this thread’s folder."),
                ui::WARNING,
            ),
            (false, _) => (
                format!("{shown} is outside this thread’s folder."),
                ui::WARNING,
            ),
            (true, false) => (
                format!("{shown} leads through a link to {leads}."),
                ui::MUTED,
            ),
        };
        rows.push(Row::Says(words.into(), shade));
    }
    rows
}

/// The button that also stops the agent from asking about what follows.
pub(super) fn session_name(plan: bool) -> &'static str {
    match plan {
        true => "Start and allow edits",
        false => "Allow for session",
    }
}

impl Body {
    pub(super) fn is_plan(&self) -> bool {
        matches!(self, Self::Permission { plan: true, .. })
    }

    /// The button that says yes, and the one that says no.
    pub(super) fn answers(&self) -> [&'static str; 2] {
        match self {
            Self::Question { .. } => ["Answer", "Skip"],
            Self::Permission { plan: true, .. } => ["Start", "Keep planning"],
            Self::Permission { .. } => ["Allow once", "Deny"],
        }
    }
}

struct Asked<'a> {
    plan: bool,
    tool: &'a str,
    input: &'a Value,
    description: Option<&'a str>,
    grants: &'a [Grant],
    why: &'a Why,
}

/// The rows of a permission request. `reach` is what the disk says, once it has.
fn rows(
    asked: &Asked,
    reach: Option<&Reach>,
    folder: &Path,
    provider: &str,
    held: &[Grant],
) -> Vec<Row> {
    let folders = [folder];
    let (mut verb, name) = readable::asks(asked.tool, asked.input, &folders);
    match reach.and_then(|reach| reach.existing) {
        Some(Existing::Nothing) => verb = "Create".into(),
        Some(_) => verb = "Replace".into(),
        None => {}
    }
    let mut blocks = readable::blocks(asked.input, &folders);
    // The title names it already, and names all of it.
    let titled = |b: &readable::Block| {
        b.tone == Tone::File && b.name.is_none() && Some(b.text.replace('\n', "\\n")) == name
    };
    if let Some(i) = blocks.iter().position(titled) {
        blocks.remove(i);
    }
    let mut rows = vec![title(&verb, name.as_deref())];
    // A description that the input also holds is drawn once.
    let says = |text: &str| unmistakable(&readable::visible(text), Tone::Field);
    let description = asked
        .description
        .map(|text| (readable::visible(text), says(text)));
    if let Some((_, said)) = description.filter(|(text, _)| blocks.iter().all(|b| b.text != *text))
    {
        rows.push(Row::Says(said.into(), ui::TEXT));
    }
    if let Some(reason) = &asked.why.reason {
        rows.push(Row::Says(says(reason).into(), ui::MUTED));
    }
    rows.extend(
        reach
            .map(|reach| notes(reach, folder))
            .into_iter()
            .flatten(),
    );
    let command = asked.input["command"].as_str().map(readable::visible);
    for block in &mut blocks {
        // The title says that this is the command.
        if name.is_none() && block.name.as_deref() == Some("command") {
            block.name = None;
        }
        block.text = unmistakable(&block.text, block.tone);
    }
    for block in blocks {
        // Only the plan itself has no name.
        if asked.plan && block.name.is_none() {
            rows.extend(plan::lines(&block.text).into_iter().map(Row::Plan));
            continue;
        }
        let pieces = pieces(vec![block]).into_iter().enumerate();
        rows.extend(pieces.map(|(i, piece)| Row::Piece(piece, i > 0)));
    }
    // Under the request itself, so that a small window shows that first.
    if !asked.grants.is_empty() {
        let button = session_name(asked.plan);
        let words = format!("“{button}” covers, while {provider} runs:");
        rows.push(Row::Offer(words.into()));
        for (words, value) in readable::grants(asked.grants, held) {
            // Twice the same text would ask to be compared.
            rows.push(match value {
                Some(value) if words == "Run" && command.as_deref() == Some(&value) => {
                    Row::Grant("Run this same command again".into(), None)
                }
                value => Row::Grant(
                    words.into(),
                    value.map(|value| unmistakable(&value, Tone::Field).into()),
                ),
            });
        }
    }
    rows
}

impl Row {
    /// What a screen reader reads.
    fn spoken(&self) -> SharedString {
        match self {
            Self::Title(text, _) | Self::Says(text, _) | Self::Offer(text) => text.clone(),
            Self::Plan(line) => line.source.clone(),
            Self::Piece(piece, _) => match &piece.name {
                Some(name) => format!("{name}: {}", piece.text).into(),
                None => piece.text.clone(),
            },
            Self::Grant(words, Some(value)) => format!("{words} {value}").into(),
            Self::Grant(words, None) => words.clone(),
        }
    }

    fn size(&self) -> usize {
        // A blank line takes room as well.
        let lines = |text: &str| text.len() + 40 * text.matches('\n').count();
        let own = lines(&self.spoken());
        // Each line of a plan is a row of its own.
        own + if matches!(self, Self::Plan(_)) { 40 } else { 0 }
    }

    /// Whether `next` goes on with the same change or the same text, so that no
    /// gap belongs between them.
    fn runs_into(&self, next: Option<&Self>) -> bool {
        if matches!((self, next), (Self::Plan(_), Some(Self::Plan(_)))) {
            return true;
        }
        let (Self::Piece(this, _), Some(Self::Piece(next, goes_on))) = (self, next) else {
            return false;
        };
        let line = |p: &Piece| matches!(p.tone, Tone::Same | Tone::Removed | Tone::Added);
        *goes_on || line(this) && line(next)
    }

    fn view(&self, index: usize, next: Option<&Self>, window: &Window, cx: &App) -> Stateful<Div> {
        work::drew(Part::RequestRow);
        let row = div()
            .id(("request-row", index))
            .role(Role::Label)
            .aria_value(self.spoken())
            .flex_shrink_0()
            .w_full()
            .when(!self.runs_into(next), |row| row.pb(px(5.)));
        match self {
            Self::Title(text, name) => row
                .debug_selector(|| "request-title".into())
                .text_color(ui::STRONG)
                .child(titled(text, name.as_ref(), window, cx)),
            Self::Says(text, shade) => row.text_color(*shade).child(text.clone()),
            Self::Piece(piece, _) => row.child(piece.view(&[], cx)),
            Self::Plan(line) => row.child(line.view(window, cx)),
            Self::Offer(text) => row
                .debug_selector(|| "session-offer".into())
                .mt(px(4.))
                .pt(px(8.))
                .border_t_1()
                .border_color(ui::BORDER)
                .font_weight(FontWeight::SEMIBOLD)
                .child(text.clone()),
            Self::Grant(words, value) => row.child(super::allowed::line(words, value.as_ref(), cx)),
        }
    }
}

/// A sentence with the name in it in the font for code.
fn titled(
    text: &SharedString,
    name: Option<&Range<usize>>,
    window: &Window,
    cx: &App,
) -> StyledText {
    let mut words = window.text_style();
    words.font_weight = FontWeight::SEMIBOLD;
    words.color = ui::STRONG.into();
    let mut code = words.clone();
    code.font_family = ui::code(cx);
    let runs = match name {
        Some(name) => vec![
            words.to_run(name.start),
            code.to_run(name.len()),
            words.to_run(text.len() - name.end),
        ],
        None => vec![words.to_run(text.len())],
    };
    StyledText::new(text.clone()).with_runs(runs)
}

/// The last thing in the card, which notes that it has been in view.
pub(super) fn end(read: Rc<Cell<Read>>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if window.content_mask().bounds.contains(&bounds.origin)
                && read.replace(Read::ToTheEnd) == Read::Partly
            {
                // The buttons were drawn before anyone could know.
                window.request_animation_frame();
            }
        },
    )
    .flex_shrink_0()
    .w_full()
    .h(px(1.))
}

impl Card {
    pub fn form(&self) -> Option<&Fields> {
        match &self.body {
            Body::Question { form, .. } => form.as_deref(),
            Body::Permission { .. } => None,
        }
    }

    /// Everything about the request is on the card.
    pub fn complete(&self) -> bool {
        self.looking.is_none()
    }

    pub fn page(&self, on: bool) -> bool {
        match &self.body {
            Body::Permission { scroll, .. } => scroll.page(on),
            Body::Question { scroll, .. } => Scroll::Whole(scroll.clone()).page(on),
        }
    }
}

/// The rows of a permission request in their scrolling box, at most `room` high.
pub(super) fn permission(
    rows: &Rc<[Row]>,
    scroll: &Scroll,
    read: &Rc<Cell<Read>>,
    room: Pixels,
    window: &Window,
    cx: &App,
) -> AnyElement {
    match scroll {
        Scroll::Whole(handle) => div()
            .id("content")
            .debug_selector(|| "request-text".into())
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .track_scroll(handle)
            .children(
                rows.iter()
                    .enumerate()
                    .map(|(i, row)| row.view(i, rows.get(i + 1), window, cx)),
            )
            .child(end(read.clone()))
            .into_any_element(),
        Scroll::Rows(state) => {
            let (rows, read) = (rows.clone(), read.clone());
            let rows = list(state.clone(), move |i, window, cx| match rows.get(i) {
                Some(row) => row.view(i, rows.get(i + 1), window, cx).into_any_element(),
                None => end(read.clone()).into_any_element(),
            });
            div()
                .debug_selector(|| "request-text".into())
                .h(room)
                .min_h_0()
                .child(rows.size_full())
                .into_any_element()
        }
    }
}

impl Chat {
    /// Puts together the card of the open request, unless it is there already.
    pub(super) fn prepare_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let request = self.thread.read(|thread| {
            let open = !thread.stopping() && thread.pending().is_none();
            let first = thread.record().session.requests().first();
            let first = first.filter(|_| open)?;
            let form = Fields::turn(thread, first);
            if form.is_some() && !thread.record().session.turn_open() {
                return None;
            }
            let same = self.card.as_ref().is_some_and(|card| {
                card.request.matches(first)
                    && match (card.form(), form) {
                        (Some(fields), Some(turn)) => fields.matches(first, turn),
                        (None, None) => true,
                        _ => false,
                    }
            });
            Some((!same).then(|| (first.clone(), form)))
        });
        if matches!(request, Some(None)) {
            return;
        }
        if self.form_focused(window, cx) {
            self.focus_draft(window, cx);
        }
        self.card = request.flatten().map(|(request, turn)| {
            self.request_serial += 1;
            self.choices.clear();
            let mut card = self.card_for(&request, None, cx);
            if let Body::Question {
                form, questions, ..
            } = &mut card.body
            {
                self.at = super::questions::At::first(questions);
                if let Some(turn) = turn {
                    let (acp, target) = self.thread.read(|thread| {
                        (
                            thread.active_provider() == crate::accounts::Provider::Acp,
                            thread.answer_target(),
                        )
                    });
                    *form = Some(Box::new(Fields::new(
                        request, turn, acp, target, window, cx,
                    )));
                }
            }
            card
        });
    }

    fn card_for(&self, request: &Request, reach: Option<&Reach>, cx: &mut Context<Self>) -> Card {
        let mut looking = None;
        let body = match &request.ask {
            Ask::Question { questions, .. } => Body::Question {
                questions: questions.clone().into(),
                scroll: ScrollHandle::new(),
                form: None,
            },
            Ask::Permission {
                tool,
                input,
                description,
                grants,
                why,
            } => {
                let folder = self.working_directory();
                let grants = if self.on_board() {
                    &[][..]
                } else {
                    grants.as_slice()
                };
                let asked = Asked {
                    plan: request.ask.plan().is_some(),
                    tool,
                    input,
                    description: description.as_deref(),
                    grants,
                    why,
                };
                if reach.is_none() && reach::applies(input, why) {
                    looking = Some(look(request, folder.clone(), cx));
                }
                let provider = self.thread.read(Thread::active_provider).name();
                let held = self.thread.read(|thread| thread.allowed().to_vec());
                let rows: Rc<[Row]> = rows(&asked, reach, &folder, provider, &held).into();
                let long = rows.iter().map(Row::size).sum::<usize>() > LONG;
                let scroll = if long {
                    // One more for the end.
                    let list = ListState::new(rows.len() + 1, ListAlignment::Top, px(200.));
                    Scroll::Rows(list)
                } else {
                    Scroll::Whole(ScrollHandle::new())
                };
                let asks = rows.first().map(Row::spoken).unwrap_or_default();
                Body::Permission {
                    asks,
                    rows,
                    scroll,
                    offers: !grants.is_empty(),
                    plan: request.ask.plan().is_some(),
                }
            }
        };
        Card {
            request: RequestKey::new(request),
            body,
            read: Rc::default(),
            looking,
        }
    }
}

/// Asks the disk what the request would reach, and then puts that on its card.
fn look(request: &Request, folder: std::path::PathBuf, cx: &mut Context<Chat>) -> Task<()> {
    let request = request.clone();
    cx.spawn(async move |chat, cx| {
        let asked = request.clone();
        let reach = cx.background_spawn(async move {
            match &asked.ask {
                Ask::Permission {
                    tool, input, why, ..
                } => reach::look(tool, input, why, &folder),
                Ask::Question { .. } => Reach::default(),
            }
        });
        let reach = reach.await;
        let _ = chat.update(cx, |chat, cx| {
            if chat
                .card
                .as_ref()
                .is_some_and(|c| c.request.matches(&request))
            {
                chat.card = Some(chat.card_for(&request, Some(&reach), cx));
                cx.notify();
            }
        });
    })
}
