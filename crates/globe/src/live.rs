mod activity;
#[cfg(target_os = "macos")]
mod aloud;
pub(crate) mod chunks;
mod colours;
mod connected;
pub(crate) use connected::ConnectedTranscript;
mod drift;
mod find;
mod globe;
pub(crate) mod links;
mod output;
mod paging;
mod reveal;
pub(crate) mod shown;
mod steps;

#[cfg(target_os = "macos")]
use crate::shell::voice::read_aloud;
use crate::{
    chat::activity::{Preferences, ToolCalls},
    flow::{Band, MAP_INSET},
    graph::Graph,
    history::Source,
    logo,
    models::Catalog,
    motion::reduce_motion,
    pictures, plan,
    press::Fixed,
    readable::{Found, Piece, found_ground, highlights, with_words},
    text_size,
    ui::{self, button},
    work::{self, Part},
};
use chunks::{Body, Rows};
pub(crate) use colours::{Coloured, Ink, Side as CodeSide, install as colour_code};
use drift::{Drift, Drifting, Frame, OVERSCAN, Page};
use find::Find;
pub(crate) use find::{Look, Passage, Place, said};
use globe_core::{
    readable::{Block, Work, blocks, exchange, summary, visible},
    session::{
        BlockId, BlockState, Item, ItemContent, Picture, Session, Status, ToolCall, ToolCallId,
        ToolInput, Turn, TurnState,
    },
};
use globe_engine::thread::said_against;
use gpui::{prelude::*, *};
use gpui_base::{SelectableText, TextSelection};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::text::{RangeHighlight, TextView, TextViewState, TextViewStyle};
pub(crate) use links::OpenFile;
use links::{Asked, Target};
use output::printed;
use paging::Jump;
pub(crate) use paging::Way;
use reveal::{Next, ROOM, Reveal, Words};
use shown::{Shown, Side};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use steps::{Steps, is_step, speaks};

/// The widest column of text, at the usual text size.
pub(crate) const COLUMN: f32 = 740.;
/// The least room beside the text. The map takes it up on the right.
const GUTTER: f32 = 54.;
/// The part of the gutter that reacts to the mouse.
const MAP_WIDTH: f32 = 42.;

pub(crate) struct Live {
    // Plain selectable text needs a focus target for the root's Copy action.
    focus: FocusHandle,
    list: ListState,
    /// The text size that the rows were laid out for.
    scale: f32,
    drift: Rc<RefCell<Drift>>,
    /// While the map is dragged, how far below the top of the viewport it was grabbed.
    scrub: Option<f32>,
    selection: Option<Selection>,
    #[cfg(target_os = "macos")]
    reading_visible: Option<WeakEntity<read_aloud::Visible>>,
    sections: Vec<Section>,
    calls: ToolCalls,
    /// Where the agent works, to name the files of its calls from.
    folders: Vec<PathBuf>,
    /// The thread's folder. Paths in a reply are in it, or they lead nowhere.
    folder: Arc<Path>,
    pictures: PathBuf,
    /// Where the mouse button went down, in the conversation.
    pressed: Option<Point<Pixels>>,
    /// The address of a link that waits for a second look.
    asked: Option<Asked>,
    /// The calls that wait for the user to allow them.
    asking: Vec<ToolCallId>,
    finished_turns: usize,
    finished_sections: usize,
    /// How the last of those turns ended.
    ended: Option<Ended>,
    /// The text of the last row, when the last frame showed one.
    tail: Option<WeakEntity<TextViewState>>,
    reveal: Reveal,
    /// Where this frame draws the row that waits for the reply.
    room: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Why the reply waits, beside the globe.
    retry: Option<SharedString>,
    /// The turn that the agent works on, and when it began if this chat saw that.
    working: Option<(usize, Option<Instant>)>,
    /// Where this frame draws tables, which scroll sideways themselves.
    tables: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// Where this frame draws the words that move.
    words: Words,
    /// When the small globe started to turn. It moves in the frames that the
    /// large one asks for, and asks for none.
    born: Instant,
    /// Wakes the view for the next frame of a slow motion.
    timer: Option<Task<()>>,
    /// Where the next frame goes.
    jump: Option<Jump>,
    /// The last key went down a page, maybe to the end.
    paged: bool,
    find: Option<Find>,
    /// Adds conversation actions only when the user opens a message menu.
    pub(crate) message_menu: Option<MessageMenu>,
}

pub(crate) enum Message {
    Prompt(usize),
    Reply(BlockId, Option<String>),
}

type MessageMenu = Rc<dyn Fn(Message, PopupMenu, &App) -> PopupMenu>;

/// A public reply or a selection, captured at the time its menu was opened.
pub(crate) struct Cite(pub String);
impl EventEmitter<Cite> for Live {}

/// What a chat shows, for [`Live::sync`].
pub(crate) struct Update<'a> {
    pub session: &'a Session,
    pub sources: &'a BTreeMap<usize, Source>,
    /// Who writes the reply to a prompt that the agent has not answered yet.
    pub next: Option<&'a Source>,
    /// Where the agent works.
    pub folder: &'a Path,
    /// Where the pictures of the prompts are, if they were saved.
    pub pictures: Option<PathBuf>,
    /// When the oldest news came, or `None` if all of it is from before the chat was shown.
    pub arrived: Option<Instant>,
}

/// What a turn looked like when it was drawn for good.
struct Ended {
    state: TurnState,
    reason: Option<String>,
    items: usize,
    followups: usize,
}

impl Ended {
    fn of(turn: &Turn) -> Self {
        Self {
            state: turn.state.clone(),
            reason: turn.reason.clone(),
            items: turn.items.len(),
            followups: turn.followups.len(),
        }
    }

    fn is(&self, turn: &Turn) -> bool {
        let items = self.items == turn.items.len();
        items
            && self.followups == turn.followups.len()
            && self.state == turn.state
            && self.reason == turn.reason
    }
}

/// The rows that the mouse has passed while selecting text.
#[derive(Clone, Copy)]
struct Selection {
    first: usize,
    last: usize,
    dragging: bool,
}

impl Selection {
    fn reach(&mut self, row: usize) {
        self.first = self.first.min(row);
        self.last = self.last.max(row);
    }
}

/// The original prompt, or a follow-up within that same turn.
type PromptKey = (usize, Option<usize>);

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Key {
    /// What the prompt shows, above its words.
    Pictures(PromptKey),
    Prompt(PromptKey),
    Author(usize),
    /// The steps from this one on, up to the next text.
    Steps(BlockId),
    Item(BlockId),
    Answer(usize, u64),
    Notice(usize),
    ToolError(BlockId),
    /// The room for the globe while the agent works.
    Wait,
}

struct Section {
    key: Key,
    start: usize,
    body: Body,
    pictures: Vec<Picture>,
    details: Option<Details>,
    steps: Option<Steps>,
    /// Its rows are left out, because the steps it belongs to are closed.
    folded: bool,
    /// It is under the line of several steps.
    nested: bool,
    author: Option<Source>,
    /// Who will write the reply, until the agent says who does.
    next: Option<Source>,
    version: Option<Version>,
}

/// What of an item its section shows, apart from text that streams into it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Version {
    state: BlockState,
    // Completing the block and receiving its tool result are separate events.
    finished: bool,
    refused: bool,
    /// The call has a result, and what it started still runs.
    background: bool,
    /// It waits for the user to allow it.
    asking: bool,
    /// How much a subagent has said and done.
    work: usize,
}

impl Version {
    const STREAMING: Self = Self {
        state: BlockState::Streaming,
        finished: false,
        refused: false,
        background: false,
        asking: false,
        work: 0,
    };

    fn of(item: &Item, session: &Session) -> Self {
        fn steps(work: &[Arc<Item>], session: &Session) -> usize {
            let step = |item: &Arc<Item>| match &item.content {
                // One that waits counts for less than one that goes on.
                ItemContent::ToolCall(call) => {
                    let asks = session.asking().any(|asking| *asking == call.call);
                    2 - usize::from(asks)
                        + usize::from(call.result.is_some())
                        + steps(&call.work, session)
                }
                _ => 1,
            };
            work.iter().map(step).sum()
        }
        let call = match &item.content {
            ItemContent::ToolCall(call) => Some(call),
            _ => None,
        };
        Self {
            state: item.state,
            finished: call.is_some_and(|call| call.result.is_some()),
            refused: call.is_some_and(ToolCall::refused),
            background: call.is_some_and(|call| {
                let tasks = session.background().iter();
                tasks
                    .filter_map(|task| task.call.as_ref())
                    .any(|c| *c == call.call)
            }),
            asking: call.is_some_and(|call| session.asking().any(|asking| *asking == call.call)),
            work: call.map_or(0, |call| steps(&call.work, session)),
        }
    }
}

struct Details {
    title: SharedString,
    /// What a tool call did, for the closed row.
    summary: SharedString,
    /// Nothing for thinking.
    work: Option<Work>,
    files: Vec<String>,
    /// The rows of a complete tool input. Thinking, and input that is still
    /// arriving, are in the section's body.
    input: Vec<Piece>,
    expanded: bool,
    /// The settled block, until someone expands it and its rows are needed.
    unopened: Option<Arc<Item>>,
    output: Option<Body>,
    finished: bool,
    background: bool,
    /// It waits for the user to allow it.
    asking: bool,
    /// The agent has moved on, also when the step never finished.
    over: bool,
    error: bool,
    /// It never ran.
    refused: bool,
    /// The user is why.
    declined: bool,
    /// It was a question, and the user chose an answer.
    answered: bool,
}

impl Section {
    fn new(key: Key) -> Self {
        Self {
            key,
            start: 0,
            body: Body::default(),
            pictures: Vec::new(),
            details: None,
            steps: None,
            folded: false,
            nested: false,
            author: None,
            next: None,
            version: None,
        }
    }

    fn len(&self) -> usize {
        if self.folded {
            return 0;
        }
        if let Some(steps) = &self.steps {
            return steps.shown().into();
        }
        if let Some(d) = &self.details {
            if !d.expanded {
                return 1;
            }
            return 1 + d.input.len() + self.body.len() + d.output.as_ref().map_or(0, Body::len);
        }
        if matches!(self.key, Key::Pictures(_) | Key::Author(_) | Key::Wait) {
            return 1;
        }
        self.body.len()
    }

    fn end(&self) -> usize {
        self.start + self.len()
    }

    /// Space above a row of this section.
    fn gap(&self, part: usize) -> f32 {
        match self.key {
            // The words come right after what they are about.
            Key::Prompt(_) if !self.pictures.is_empty() && part == 0 => 8.,
            Key::Pictures(_) | Key::Prompt(_) if part == 0 => 26.,
            Key::Pictures(_) => 0.,
            Key::Prompt(_) => 2.,
            Key::Author(_) => 20.,
            Key::Notice(_) | Key::ToolError(_) | Key::Answer(..) => 12.,
            Key::Wait => 0.,
            Key::Item(_) if self.details.is_none() => self.body.row(part).gap.into(),
            Key::Steps(_) => 6.,
            Key::Item(_) if part == 0 && self.nested => 1.,
            Key::Item(_) if part == 0 => 6.,
            Key::Item(_) => 0.,
        }
    }

    /// The row's band in the map, with a guess at its height in a column of `width`.
    fn band(&self, part: usize, width: f32) -> Band {
        let text = |body: &Body, part: usize, line: f32| {
            let wrapped = body.bytes(part) as f32 * 7.2 / width;
            wrapped.ceil().max(body.row(part).lines.into()) * line
        };
        let weight = |body: &Body, part: usize| (body.bytes(part) as f32 / 180.).min(0.9);
        let (height, color, density) = match (&self.key, &self.details) {
            (Key::Prompt(_), _) => (text(&self.body, part, 24.) + 24., 0xcbabff, 1.),
            (Key::Pictures(_), _) => (pictures::HEIGHT, 0xcbabff, 0.6),
            (Key::Author(_), _) => (24., 0xffab80, 0.3),
            (Key::Notice(_) | Key::ToolError(_), _) => (text(&self.body, part, 24.), 0xffbf9f, 0.6),
            (Key::Answer(..), _) => (text(&self.body, part, 24.), 0xcbabff, 0.6),
            (Key::Wait, _) => (ROOM, 0, 0.),
            (Key::Steps(_), _) => {
                let color = self.steps.as_ref().map_or(0, Steps::color);
                (26., color, 0.45)
            }
            (Key::Item(_), Some(details)) if part == 0 => {
                let color = match (details.error, details.declined) {
                    (_, true) => 0xffbf9f,
                    (true, _) => 0xffafbc,
                    _ => 0x87dcbd,
                };
                (26., color, 0.45)
            }
            (Key::Item(_), Some(details)) => match details.input.get(part - 1) {
                Some(piece) => {
                    let wrapped = (piece.text.len() as f32 * 7.2 / width).ceil();
                    let height = wrapped.max(piece.text.lines().count() as f32) * 20.;
                    let weight = (piece.text.len() as f32 / 180.).min(0.9);
                    (height + 6., 0x9aaeff, weight)
                }
                None => {
                    let part = part - 1 - details.input.len();
                    let (body, part) = match part.checked_sub(self.body.len()) {
                        Some(part) => (details.output.as_ref().expect("output row"), part),
                        None => (&self.body, part),
                    };
                    (text(body, part, 20.) + 12., 0x9aaeff, weight(body, part))
                }
            },
            (Key::Item(_), None) => {
                let color = if self.body.row(part).code {
                    0x9aaeff
                } else {
                    0xe4cee1
                };
                let height = text(&self.body, part, 24.);
                (height, color, weight(&self.body, part))
            }
        };
        Band {
            top: 0.,
            height,
            gap: self.gap(part),
            color,
            density,
        }
    }

    fn update_item(
        &mut self,
        item: &Arc<Item>,
        session: &Session,
        folders: &[&Path],
    ) -> Option<usize> {
        let version = Version::of(item, session);
        let settled = item.state != BlockState::Streaming;
        if settled && self.version == Some(version) {
            return None;
        }
        let first_changed_row = if self.version == Some(version) {
            self.start + self.len().saturating_sub(1)
        } else {
            // The final block can correct any part of the streamed version.
            self.body = Body::default();
            self.start
        };
        self.version = Some(version);
        let title = match &item.content {
            ItemContent::Text(text) => {
                if settled {
                    self.body = Body::Shared(Rows::new(item.clone()));
                } else {
                    self.body.extend(text, true);
                }
                self.details = None;
                return Some(first_changed_row);
            }
            ItemContent::Thinking(_) => "Thinking".into(),
            ItemContent::ToolCall(tool) => visible(&tool.name).into_owned().into(),
        };
        let (mut did, mut declined, mut error) = (String::new(), false, false);
        let (mut work, mut files, mut answered) = (None, Vec::new(), false);
        if let ItemContent::ToolCall(tool) = &item.content {
            work = Some(Work::of(&tool.name));
            files = tool.files().into_iter().map(str::to_owned).collect();
            if let ToolInput::Complete(input) = &tool.input {
                did = summary(input, folders);
            }
            let chose = !tool.answers.is_empty();
            // The plan that the rest of the thread follows stays open too. One that
            // was turned down gives its place to what the user said about it.
            let plan = work == Some(Work::Plan);
            answered = chose || (plan && tool.result.is_some() && !tool.declined);
            if plan
                && tool.declined
                && let Some(result) = &tool.result
                && let Some(words) = said_against(&printed(&result.output))
            {
                did = format!("You said: {}", visible(words).replace('\n', " "));
            }
            if chose {
                did = visible(&tool.answers.join(" · ")).replace('\n', " ");
            }
            declined = tool.declined && version.refused;
            error = tool.result.as_ref().is_some_and(|r| r.is_error) && !version.refused;
        }
        // What was asked and answered stays readable without a click.
        let expanded = match &self.details {
            Some(details) if details.answered == answered => details.expanded,
            _ => answered,
        };
        // Keep settled blocks only. Holding a streaming one would make the
        // session copy its text for the next delta.
        let unopened = (settled && !expanded).then(|| item.clone());
        let fill = unopened.is_none();
        self.details = Some(Details {
            title,
            summary: did.into(),
            work,
            files,
            input: Vec::new(),
            expanded,
            unopened,
            output: None,
            finished: version.finished,
            background: version.background,
            asking: version.asking,
            over: false,
            error,
            refused: version.refused,
            answered,
            declined,
        });
        if fill {
            let asking: Vec<_> = session.asking().cloned().collect();
            self.fill_details(item, folders, &asking);
        }
        Some(first_changed_row)
    }

    fn fill_details(&mut self, item: &Item, folders: &[&Path], asking: &[ToolCallId]) {
        match &item.content {
            ItemContent::Text(_) => {}
            ItemContent::Thinking(text) => self.body.extend(text, false),
            ItemContent::ToolCall(tool) => {
                if let ToolInput::Partial(text) = &tool.input {
                    self.body.extend(text, false);
                }
                if !tool.work.is_empty() {
                    self.body = Body::plain(&steps::told(&tool.work, folders, asking));
                }
                if let Some(details) = &mut self.details {
                    let ToolInput::Complete(input) = &tool.input else {
                        details.output = tool
                            .result
                            .as_ref()
                            .map(|r| Body::plain(&printed(&r.output)));
                        return;
                    };
                    let asked = (details.work == Some(Work::Question))
                        .then(|| exchange(input, &tool.answers))
                        .flatten();
                    // The answers are all that the output of a question holds, and a
                    // plan's repeats the plan to the model.
                    let told = asked.is_some() && !tool.answers.is_empty()
                        || details.work == Some(Work::Plan);
                    if !told {
                        details.output = tool
                            .result
                            .as_ref()
                            .map(|r| Body::plain(&printed(&r.output)));
                    }
                    // The line has room for the first words of it only.
                    if details.work == Some(Work::Plan)
                        && tool.declined
                        && let Some(result) = &tool.result
                        && let Some(words) = said_against(&printed(&result.output))
                    {
                        details.output = Some(Body::plain(&visible(words)));
                    }
                    let shown = asked.unwrap_or_else(|| blocks(input, folders));
                    details.input = match details.work {
                        Some(Work::Plan) => plan_pieces(shown),
                        _ => pieces(shown),
                    };
                }
            }
        }
    }
}

/// The lines of a plan, and whatever else the agent sent with it.
fn plan_pieces(blocks: Vec<Block>) -> Vec<Piece> {
    let pieces = blocks.into_iter().flat_map(|block| match &block.name {
        // Only the plan itself has no name.
        None => plan::lines(&block.text)
            .into_iter()
            .enumerate()
            .map(|(index, line)| Piece::of_plan(index, line))
            .collect(),
        Some(_) => pieces(vec![block]),
    });
    pieces.collect()
}

/// Blocks cut into pieces that are each short enough to draw alone.
pub(crate) fn pieces(blocks: Vec<Block>) -> Vec<Piece> {
    let cut = with_words(blocks).into_iter().flat_map(|(block, words)| {
        let body = Body::plain(&block.text);
        let mut name = block.name.clone().map(SharedString::from);
        // An empty text still gets a piece, for its name.
        (0..body.len().max(1)).map(move |i| {
            let place = if body.len() == 0 {
                0..0
            } else {
                body.place(i).0
            };
            Piece::new(&block, &words, place, name.take())
        })
    });
    cut.collect()
}

impl Live {
    pub(crate) fn new(graph: Entity<Graph>, cx: &mut Context<Self>) -> Self {
        // Keep the first wheel step measured even when the top margin is
        // restored for motion. GPUI reuses these sizes across idle frames.
        let list = ListState::new(0, ListAlignment::Top, px(90. + OVERSCAN));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            focus: cx.focus_handle(),
            list,
            scale: 1.,
            drift: Rc::default(),
            scrub: None,
            selection: None,
            #[cfg(target_os = "macos")]
            reading_visible: None,
            sections: Vec::new(),
            calls: ToolCalls::default(),
            folders: Vec::new(),
            pictures: PathBuf::new(),
            folder: Path::new("").into(),
            pressed: None,
            asked: None,
            asking: Vec::new(),
            finished_turns: 0,
            finished_sections: 0,
            ended: None,
            tail: None,
            reveal: Reveal::new(graph, cx.background_executor().now()),
            room: Rc::default(),
            retry: None,
            working: None,
            tables: Rc::default(),
            words: Words::default(),
            born: cx.background_executor().now(),
            timer: None,
            jump: None,
            paged: false,
            find: None,
            message_menu: None,
        }
    }

    /// Whether a table is drawn at `place`.
    pub(crate) fn has_table(&self, place: Point<Pixels>) -> bool {
        self.tables
            .borrow()
            .iter()
            .any(|table| table.contains(&place))
    }

    /// Whether the end of the conversation is out of view.
    fn more_below(&self) -> bool {
        // The list knows where it was just scrolled to, and the last frame doesn't.
        let drift = self.drift.borrow();
        drift.offset_of(self.list.logical_scroll_top()) + 1. < drift.limit()
    }

    /// Returns to the end of the transcript and follows what arrives there.
    pub(crate) fn follow(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    fn section(&mut self, next: &mut usize, key: Key) -> &mut Section {
        let index = *next;
        *next += 1;
        if self.sections.get(index).is_none_or(|s| s.key != key) {
            self.sections.truncate(index);
            self.sections.push(Section::new(key));
        }
        self.sections[index].start = self.sections[..index].last().map_or(0, Section::end);
        &mut self.sections[index]
    }

    fn user_message(
        &mut self,
        next: &mut usize,
        key: PromptKey,
        prompt: &str,
        pictures: &[Picture],
    ) {
        if !pictures.is_empty() {
            let section = self.section(next, Key::Pictures(key));
            if section.pictures.is_empty() {
                section.pictures.extend_from_slice(pictures);
            }
        }
        if pictures.is_empty() || !prompt.trim().is_empty() {
            let section = self.section(next, Key::Prompt(key));
            if section.body.len() == 0 {
                section.body = Body::plain(prompt.trim_end());
                section.pictures.extend_from_slice(pictures);
            }
        }
    }

    /// Puts the rows up to `end` in the map, in place of the `old` ones. The first frame maps every
    /// row, because their heights depend on its width.
    fn map_rows(&self, old: Range<usize>, end: usize) {
        if self.drift.borrow().viewport().size.width > px(0.) {
            let bands = self.bands(old.start..end);
            self.drift.borrow_mut().replace(old, bands);
        }
    }

    /// The bands of the given rows, at the width of the last frame.
    fn bands(&self, rows: Range<usize>) -> Vec<Band> {
        let width = f32::from(self.drift.borrow().viewport().size.width);
        // Larger text fills a line like the usual size does in a narrower column.
        let width = (width - 2. * GUTTER).max(1.) / self.scale;
        let width = width.min(COLUMN);
        let first = self.sections.partition_point(|s| s.end() <= rows.start);
        let mut bands = Vec::with_capacity(rows.len());
        for section in &self.sections[first..] {
            let parts = rows.start.max(section.start)..rows.end.min(section.end());
            if parts.start >= rows.end {
                break;
            }
            bands.extend(parts.map(|row| {
                let mut band = section.band(row - section.start, width);
                band.height *= self.scale;
                band
            }));
        }
        bands
    }

    pub(crate) fn sync(&mut self, update: Update, cx: &mut Context<Self>) {
        let Update {
            session,
            sources,
            next: writer,
            folder,
            pictures,
            arrived,
        } = update;
        self.pictures = pictures.unwrap_or_default();
        let now = cx.background_executor().now();
        let folders = session.info().map(|info| Path::new(&info.cwd));
        let folders: Vec<_> = [folder].into_iter().chain(folders).collect();
        self.folders = folders.iter().map(|folder| folder.to_path_buf()).collect();
        if *self.folder != *folder {
            self.folder = folder.into();
        }
        self.asking = session.asking().cloned().collect();
        let calls = self.visibility(cx);
        let anchor = if self.calls != calls {
            let anchor = self.reading_position();
            self.calls = calls;
            self.reveal.clear(now);
            self.reset_transcript();
            anchor
        } else {
            self.start_over_if_wrong(session);
            None
        };
        let old = self.list.item_count();
        let mut first_changed_row = self.waiting_row().unwrap_or(old);
        let mut next = self.finished_sections;
        let in_background = session.background_turn();
        self.retry = session.retry().map(|retry| match retry.attempt {
            Some((n, of)) => format!("{} Trying again ({n} of {of})…", retry.reason).into(),
            None => format!("{} Trying again…", retry.reason).into(),
        });
        for (i, turn) in session.turns().iter().enumerate().skip(self.finished_turns) {
            if let Some(prompt) = &turn.prompt {
                self.user_message(&mut next, (i, None), prompt, &turn.pictures);
            }
            let running = !matches!(turn.state, TurnState::Finished(_));
            if running || !turn.items.is_empty() {
                let author = self.section(&mut next, Key::Author(i));
                if let Some(source) = sources.get(&i) {
                    author.author.get_or_insert_with(|| source.clone());
                }
                if author.author.is_none() {
                    author.next = writer.cloned();
                }
            }
            let last = i + 1 == session.turns().len();
            // Where the steps at hand start, and whether one of them changed.
            let mut steps = None;
            let filter = activity::Filter::new(session, turn, calls);
            for (n, followups, item) in turn.entries() {
                let next_followup = followups.end;
                if !followups.is_empty()
                    && let Some((at, touched)) = steps.take()
                    && self.sum_up(at, next, false, touched)
                {
                    first_changed_row = first_changed_row.min(self.sections[at].start);
                }
                for index in followups {
                    let message = &turn.followups[index];
                    self.user_message(
                        &mut next,
                        (i, Some(index)),
                        &message.text,
                        &message.pictures,
                    );
                }
                let Some(item) = item else { break };
                if !filter.shows(item) {
                    if let Some(previous) = self.sections.get(next)
                        && matches!(previous.key, Key::Steps(id) | Key::Item(id) if id == item.block)
                    {
                        first_changed_row = first_changed_row.min(previous.start);
                    }
                    if let Some(reason) = activity::failure(item) {
                        let section = self.section(&mut next, Key::ToolError(item.block));
                        if section.body.len() == 0 {
                            section.body = Body::plain(&reason);
                            first_changed_row = first_changed_row.min(section.start);
                        }
                    }
                    continue;
                }
                if speaks(item) {
                    if let Some((at, touched)) = steps.take()
                        && self.sum_up(at, next, false, touched)
                    {
                        first_changed_row = first_changed_row.min(self.sections[at].start);
                    }
                } else if steps.is_none() && is_step(item) {
                    let end = turn
                        .followups
                        .get(next_followup)
                        .map_or(turn.items.len(), |message| {
                            message.after_items.min(turn.items.len())
                        });
                    let run = turn.items[n..end].iter().take_while(|item| !speaks(item));
                    let count = run
                        .filter(|item| is_step(item) && filter.shows(item))
                        .count();
                    let at = next;
                    let first = self.sections.get(at + 1);
                    let first = first.and_then(|section| section.details.as_ref());
                    let first_is_open = first.is_some_and(|step| step.expanded);
                    let section = self.section(&mut next, Key::Steps(item.block));
                    let head = section.steps.get_or_insert_default();
                    let grew = head.grow(count, first_is_open);
                    if grew {
                        first_changed_row = first_changed_row.min(section.start);
                    }
                    steps = Some((at, grew));
                }
                let head = steps.and_then(|(at, _)| self.sections[at].steps.as_ref());
                let folded = head.is_some_and(Steps::folds);
                let nested = head.is_some_and(Steps::shown);
                let section = self.section(&mut next, Key::Item(item.block));
                if (section.folded, section.nested) != (folded, nested) {
                    (section.folded, section.nested) = (folded, nested);
                    first_changed_row = first_changed_row.min(section.start);
                }
                let streamed = section
                    .version
                    .is_none_or(|version| version.state == BlockState::Streaming);
                let Some(row) = section.update_item(item, session, &folders) else {
                    continue;
                };
                first_changed_row = first_changed_row.min(row);
                if let Some((_, touched)) = &mut steps {
                    *touched = true;
                }
                if !last {
                    continue;
                }
                let settled = item.state != BlockState::Streaming;
                match &item.content {
                    ItemContent::Text(text) => {
                        self.reveal.write(item.block, text, settled, arrived, now);
                    }
                    ItemContent::ToolCall(tool) if settled && streamed => {
                        self.reveal.open(&folders, &tool.files(), now, cx);
                    }
                    _ => {}
                }
            }
            if let Some((at, touched)) = steps
                && self.sum_up(at, next, running, touched)
            {
                first_changed_row = first_changed_row.min(self.sections[at].start);
            }
            for answer in find::unlisted_answers(turn) {
                let section = self.section(&mut next, Key::Answer(i, answer.opened_at));
                if section.body.len() == 0 {
                    section.body = Body::plain(&find::answer_files(answer));
                    first_changed_row = first_changed_row.min(section.start);
                }
            }
            if matches!(turn.state, TurnState::Finished(_)) {
                if let Some(text) = find::notice(turn) {
                    self.section(&mut next, Key::Notice(i)).body = Body::plain(&visible(&text));
                }
                // A step that still runs in the background can change after its turn.
                if i == self.finished_turns && in_background.is_none_or(|turn| i < turn) {
                    self.finished_turns += 1;
                    self.finished_sections = next;
                    self.ended = Some(Ended::of(turn));
                }
            }
        }
        if let Some(turn) = session.turns().last() {
            let writes = calls != ToolCalls::Zen
                && turn.items.last().is_some_and(|item| {
                    let text = matches!(&item.content, ItemContent::Text(text) if !text.is_empty());
                    text && item.state == BlockState::Streaming
                });
            let works = session.status() == Status::Working;
            let number = session.turns().len();
            if !works {
                self.working = None;
            } else if self.working.is_none_or(|(turn, _)| turn != number) {
                self.working = Some((number, arrived.map(|_| now)));
            }
            self.reveal.wait(
                works && !writes,
                calls.hidden() || turn.items.is_empty(),
                now,
            );
        }
        if self.reveal.room(now).is_some() {
            self.section(&mut next, Key::Wait);
        }
        self.sections.truncate(next);
        let count = self.sections.last().map_or(0, Section::end);
        let common = count.min(old);
        if count != old {
            self.list.splice(common..old, count - common);
        }
        if first_changed_row < common {
            self.list.remeasure_items(first_changed_row..common);
        }
        if count != old || first_changed_row < common {
            self.map_rows(first_changed_row.min(common)..old, count);
        }
        if let Some(anchor) = anchor {
            self.restore_reading_position(anchor);
        }
        self.look_again(session, cx);
        cx.notify();
    }

    fn visibility(&self, cx: &App) -> ToolCalls {
        Preferences::get(cx).calls.for_display(self.finding())
    }

    pub(crate) fn visibility_changed(&self, cx: &App) -> bool {
        self.calls != self.visibility(cx)
    }

    /// A window shows what is on disk before its engine answers. There, a reply
    /// that still runs counts as cut off. The engine knows better.
    fn start_over_if_wrong(&mut self, session: &Session) {
        let Some(ended) = &self.ended else {
            return;
        };
        let now = session.turns().get(self.finished_turns - 1);
        if now.is_some_and(|turn| ended.is(turn)) {
            return;
        }
        self.reset_transcript();
    }

    fn reset_transcript(&mut self) {
        self.sections.clear();
        (self.finished_turns, self.finished_sections) = (0, 0);
        self.ended = None;
        self.selection = None;
        self.tail = None;
        self.jump = self.jump.filter(|jump| matches!(jump, Jump::Turn(_)));
        self.list.reset(0);
        self.drift.borrow_mut().replace_all(Vec::new());
    }

    /// Adds streamed text to the reply at the end without drawing a frame. Its
    /// text view asks for one when it has parsed the text, so an earlier frame
    /// would show nothing new. Returns false when this needs a full [`Self::sync`].
    pub(crate) fn stream(
        &mut self,
        session: &Session,
        block: BlockId,
        cx: &mut Context<Self>,
    ) -> bool {
        let grows = |section: &&mut Section| {
            section.key == Key::Item(block) && section.version == Some(Version::STREAMING)
        };
        let item = session.turns().last().and_then(|turn| turn.items.last());
        let item = item.filter(|item| item.block == block && item.state == BlockState::Streaming);
        if self.calls.hidden()
            && item.is_some_and(|item| {
                is_step(item)
                    || self.calls == ToolCalls::Zen && matches!(item.content, ItemContent::Text(_))
            })
        {
            return true;
        }
        let text = match item.map(|item| &item.content) {
            Some(ItemContent::Text(text)) => text,
            Some(ItemContent::Thinking(text)) => return self.keep(text, grows),
            Some(ItemContent::ToolCall(tool)) if let ToolInput::Partial(text) = &tool.input => {
                return self.keep(text, grows);
            }
            _ => return false,
        };
        let Some(section) = self.sections.last_mut().filter(grows) else {
            return false;
        };
        let Some(row) = section
            .end()
            .checked_sub(1)
            .filter(|&row| row >= section.start)
        else {
            return false;
        };
        section.body.extend(text, true);
        let now = cx.background_executor().now();
        self.reveal.write(block, text, false, Some(now), now);
        self.list.remeasure_items(row..row + 1);
        let end = section.end();
        if end > row + 1 {
            // The next paragraph has started. Only this view shows it, in a row that has no text
            // view yet. The old one is done.
            self.tail = None;
            self.list.splice(row + 1..row + 1, end - row - 1);
            self.map_rows(row..row + 1, end);
            cx.notify();
            return true;
        }
        if let Some(tail) = self.tail.as_ref().and_then(WeakEntity::upgrade) {
            let text = section.body.part(section.body.len() - 1);
            let shown = Shown::new(text, &self.folder);
            tail.update(cx, |tail, cx| tail.set_text(&shown.text, cx));
        }
        true
    }

    /// Takes what arrives for a step that is closed, so that it is there when someone opens it.
    /// Its row shows none of that, so nothing is drawn. Returns whether the step is closed.
    fn keep(&mut self, text: &str, grows: impl Fn(&&mut Section) -> bool) -> bool {
        // The row where the globe waits comes after the last step.
        let mut sections = self.sections.iter_mut().rev();
        let section = sections.find(|section| section.key != Key::Wait);
        let Some(section) = section.filter(grows) else {
            return false;
        };
        if section.details.as_ref().is_none_or(|step| step.expanded) {
            return false;
        }
        section.body.extend(text, false);
        true
    }

    /// The row where the globe waits, which is always the last one.
    fn waiting_row(&self) -> Option<usize> {
        let last = self.sections.last()?;
        (last.key == Key::Wait).then_some(last.start)
    }

    /// Prepares the globe and the words for a frame, and adds or removes the row for the globe.
    fn advance(&mut self, window: &Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.room.set(None);
        self.tables.borrow_mut().clear();
        self.reveal
            .begin(reduce_motion(cx), window.scale_factor(), now, cx);
        let count = self.list.item_count();
        match (self.reveal.room(now).is_some(), self.waiting_row()) {
            (true, None) if count > 0 => {
                let mut next = self.sections.len();
                self.section(&mut next, Key::Wait);
                self.list.splice(count..count, 1);
                self.map_rows(count..count, count + 1);
            }
            (false, Some(row)) => {
                self.sections.pop();
                self.list.splice(row..count, 0);
                self.map_rows(row..count, row);
            }
            _ => {}
        }
        if self.reveal.is_resizing()
            && let Some(last) = self.list.item_count().checked_sub(1)
        {
            self.list.remeasure_items(last..last + 1);
        }
    }

    /// Asks for the next frame of the globe and the words, if they still move.
    fn schedule(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.timer = None;
        let worked = self.worked(cx).map(|time| {
            let into = Duration::from_nanos(time.subsec_nanos().into());
            Duration::from_secs(1) - into
        });
        match self.reveal.next(!window.is_window_active(), worked) {
            Some(Next::Frame) => window.request_animation_frame(),
            Some(Next::In(wait)) => {
                self.timer = Some(cx.spawn(async move |live, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = live.update(cx, |_, cx| cx.notify());
                }));
            }
            None => {}
        }
    }

    /// How long the agent has worked on this turn, if the chat saw it start.
    fn worked(&self, cx: &App) -> Option<Duration> {
        let (_, since) = self.working?;
        Some(
            cx.background_executor()
                .now()
                .saturating_duration_since(since?),
        )
    }

    /// What the agent is at, in words, for people who can't see the globe turn.
    fn status(&self, cx: &App) -> String {
        if self.calls.hidden() {
            return "Thinking".into();
        }
        match self.worked(cx).map(|time| time.as_secs()) {
            None | Some(0) => "Working".into(),
            Some(time @ 1..60) => format!("Working · {time} s"),
            Some(time) => format!("Working · {} min {} s", time / 60, time % 60),
        }
    }

    /// Paints the globe and the words over the transcript.
    fn overlay(&self, cx: &mut Context<Self>) -> [Div; 3] {
        let layer = |paint: fn(&mut Self, Point<Pixels>, &mut Window, &mut Context<Self>)| {
            let live = cx.entity();
            let layer = canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    live.update(cx, |live, cx| {
                        let scrolled = live.drift.borrow().offset();
                        paint(
                            live,
                            bounds.origin - point(px(0.), px(scrolled)),
                            window,
                            cx,
                        );
                    });
                },
            )
            .size_full();
            // A canvas has no opacity of its own.
            div().absolute().size_full().child(layer)
        };
        [
            layer(|live, origin, window, cx| {
                live.words = live.reveal.paint_words(origin, window, cx);
            }),
            layer(|live, origin, window, _| {
                live.reveal.paint_body(live.room.get(), origin, window);
            })
            .opacity(self.reveal.body()),
            layer(|live, origin, window, cx| {
                let (room, words) = (live.room.get(), std::mem::take(&mut live.words));
                live.reveal.paint_globe(room, origin, &words, window, cx);
                live.schedule(window, cx);
                live.settle_page(cx);
            }),
        ]
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        let start = self.sections[index].start + 1;
        let last = match &self.sections[index].steps {
            Some(steps) => index + steps.span(),
            None => index,
        };
        let old = self.sections[last].end();
        if last > index {
            self.fold(index);
        } else {
            let section = &mut self.sections[index];
            let Some(details) = &mut section.details else {
                return;
            };
            details.expanded = !details.expanded;
            if let Some(item) = details.unopened.take() {
                let folders: Vec<_> = self.folders.iter().map(PathBuf::as_path).collect();
                section.fill_details(&item, &folders, &self.asking);
            }
        }
        let mut offset = self.sections[index].end();
        for section in &mut self.sections[index + 1..] {
            section.start = offset;
            offset = section.end();
        }
        let end = self.sections[last].end();
        self.list.pause_following_tail();
        self.list.splice(start..old, end - start);
        self.map_rows(start..old, end);
        self.selection = None;
        cx.notify();
    }

    fn row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        work::drew(Part::MessageRow);
        let turn = match reduce_motion(cx) {
            true => 0.,
            false => {
                let now = cx.background_executor().now();
                globe::turned(now.saturating_duration_since(self.born).as_secs_f32())
            }
        };
        let section_ix = self.sections.partition_point(|s| s.start <= index) - 1;
        let section = &self.sections[section_ix];
        let part = index - section.start;
        let plain = matches!(
            section.key,
            Key::Prompt(_) | Key::Notice(_) | Key::ToolError(_) | Key::Answer(..)
        ) || (section.details.is_some() && part > 0);
        let found = self.marks(section, part);
        let row = div()
            .when(plain, |row| {
                let focus = self.focus.clone();
                row.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    focus.focus(window, cx)
                })
            })
            .flex()
            .flex_col()
            .w_full()
            .max_w(ui::pt(COLUMN))
            .pt(px(section.gap(part)))
            .text_size(ui::pt(15.))
            .line_height(ui::pt(24.))
            .when(section.nested, |row| row.pl(ui::pt(23.)))
            .text_color(rgb(0xe8e6f0));
        #[cfg(target_os = "macos")]
        let mut reading = None;
        let content = match section.key {
            Key::Pictures(_) => row
                .items_end()
                .child(pictures::shown(&section.pictures, &self.pictures)),
            Key::Prompt((turn, followup)) => row
                .when(followup.is_none(), |row| {
                    row.debug_selector(move || format!("live-turn-{}", turn + 1))
                })
                .items_end()
                .child(
                    div()
                        .debug_selector(|| "live-prompt".into())
                        .max_w(relative(0.9))
                        .px(px(18.))
                        .py(px(12.))
                        .rounded(px(17.))
                        .rounded_br(px(5.))
                        .bg(ui::BUBBLE)
                        .text_color(ui::STRONG)
                        .child(
                            SelectableText::new(("prompt", index), section.body.part(part))
                                .highlights(highlights(&found)),
                        ),
                ),
            Key::Author(_) => {
                let source = section.author.as_ref().or(section.next.as_ref());
                let (provider, label) = match source {
                    Some(source) if let Some(label) = &source.external_author => {
                        (None, label.clone())
                    }
                    Some(source) => (
                        Some(source.model.provider),
                        cx.global::<Catalog>()
                            .author(&source.model, &source.resolved),
                    ),
                    None => (None, "Assistant".into()),
                };
                row.flex_row()
                    .items_center()
                    .gap(px(8.))
                    .text_size(ui::pt(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .children(provider.map(|p| logo::mark(p, ui::pt(17.))))
                    .child(div().min_w_0().truncate().child(label))
            }
            Key::Answer(..) => row
                .items_end()
                .text_size(ui::pt(13.))
                .text_color(ui::MUTED)
                .debug_selector(|| "live-answer-files".into())
                .child(
                    SelectableText::new(("answer-files", index), section.body.part(part))
                        .highlights(highlights(&found)),
                ),
            Key::Notice(_) | Key::ToolError(_) => {
                let name = if matches!(section.key, Key::Notice(_)) {
                    "live-turn-notice"
                } else {
                    "live-tool-error"
                };
                row.debug_selector(move || name.into())
                    .text_size(ui::pt(13.))
                    .text_color(ui::DANGER)
                    .child(
                        SelectableText::new(("notice", index), section.body.part(part))
                            .highlights(highlights(&found)),
                    )
            }
            Key::Wait => {
                let room = self.room.clone();
                let height = self.reveal.room(cx.background_executor().now());
                row.h(px(height.unwrap_or_default()))
                    .relative()
                    .child(
                        canvas(|_, _, _| (), move |bounds, _, _, _| room.set(Some(bounds)))
                            .size_full(),
                    )
                    .child({
                        let (name, color, text) = match self.retry.clone() {
                            Some(why) => ("retry", ui::WARNING, why),
                            None if self.calls.hidden() => {
                                ("thinking", ui::MUTED, "Thinking".into())
                            }
                            None => ("working", ui::MUTED, self.status(cx).into()),
                        };
                        div()
                            .debug_selector(move || name.into())
                            .absolute()
                            .inset_0()
                            .left(px(ROOM + 4.))
                            .flex()
                            // Lower than the name of the file that faces the reader.
                            .items_end()
                            .pb(px(16.))
                            .text_size(ui::pt(13.))
                            .line_height(ui::pt(20.))
                            .text_color(color)
                            .opacity(self.reveal.body())
                            .child(text)
                    })
            }
            Key::Steps(_) => row.child(section.steps_row(section_ix, turn, cx)),
            Key::Item(block) => match &section.details {
                Some(details) if part == 0 => row.child(details.header(section_ix, turn, cx)),
                Some(details) => {
                    let offset = part - 1;
                    let inputs = details.input.len() + section.body.len();
                    let mono = |text: SharedString, error: bool| {
                        div()
                            .font_family(ui::code(cx))
                            .text_size(ui::pt(13.))
                            .line_height(ui::pt(20.))
                            .when(error, |el| el.text_color(ui::DANGER))
                            .child(
                                SelectableText::new(("tool-output", index), text)
                                    .highlights(highlights(&found)),
                            )
                    };
                    let (label, content, padding) = if let Some(piece) = details.input.get(offset) {
                        match &piece.plan {
                            // A search counts the signs too, so it marks the plan as written.
                            Some(line) if found.is_empty() => ("Input", line.view(window, cx), 1.),
                            _ => ("Input", piece.view(&found, cx).line_height(ui::pt(20.)), 3.),
                        }
                    } else if offset < inputs {
                        let text = section.body.part(offset - details.input.len());
                        let text = visible(&text).into_owned().into();
                        let label = if details.input.is_empty() {
                            "Input"
                        } else {
                            "Steps"
                        };
                        (label, mono(text, false), 6.)
                    } else {
                        let output = details.output.as_ref().expect("output row");
                        (
                            "Output",
                            mono(output.part(offset - inputs), details.error),
                            6.,
                        )
                    };
                    row.child(
                        div()
                            .debug_selector(|| "live-detail".into())
                            .bg(ui::SUNKEN)
                            .px(px(14.))
                            .py(px(padding))
                            .when(
                                details.output.is_some()
                                    && [0, details.input.len(), inputs].contains(&offset),
                                |el| {
                                    el.child(
                                        div()
                                            .text_color(ui::MUTED)
                                            .text_size(ui::pt(12.))
                                            .child(label),
                                    )
                                },
                            )
                            .child(content),
                    )
                }
                None => {
                    let (text, shape) = (section.body.part(part), section.body.row(part));
                    let shown = Shown::new(text.clone(), &self.folder);
                    let state = window.use_keyed_state(("live-body", index), cx, |_, cx| {
                        TextViewState::markdown(&shown.text, cx)
                    });
                    let watched = self.reveal.watches(block);
                    #[cfg(target_os = "macos")]
                    let (found, hit_test) = {
                        reading = section.readable().map(|id| {
                            read_aloud::Row::new(
                                read_aloud::Reply::Local(cx.weak_entity(), id),
                                &state,
                                text.clone(),
                                Some(self.folder.clone()),
                                section.body.source_range(part),
                                &self.reading_visible,
                                cx,
                            )
                        });
                        let mut found = found;
                        if let Some(word) = reading.as_ref().and_then(|row| row.mark.clone()) {
                            found.push((word, true));
                        }
                        (found, watched || reading.as_ref().is_some_and(|r| r.active))
                    };
                    #[cfg(not(target_os = "macos"))]
                    let hit_test = watched;
                    let old = window.use_keyed_state(("live-found", index), cx, |_, _| Vec::new());
                    let changed = *old.read(cx) != found;
                    state.update(cx, |state, cx| {
                        state.set_text(&shown.text, cx);
                        state.set_hit_testable(hit_test, cx);
                        if changed {
                            mark(state, &shown, &found, cx);
                        }
                    });
                    if changed {
                        old.update(cx, |old, _| *old = found);
                    }
                    if watched {
                        let (range, repeated) = section.body.place(part);
                        self.reveal.add_row(reveal::Row {
                            part,
                            state: state.clone(),
                            range,
                            repeated,
                            shown,
                            code: shape.code,
                        });
                    }
                    if section_ix + 1 == self.sections.len() && index + 1 == section.end() {
                        self.tail = Some(state.downgrade());
                    }
                    let live = cx.weak_entity();
                    let folder = || self.folder.clone();
                    let view = TextView::new(&state)
                        .link({
                            let folder = folder();
                            move |link, _| Target::of(&link.url, &folder).map(|_| link.clone())
                        })
                        .link_tooltip({
                            let folder = folder();
                            move |address, window, cx| {
                                ui::Tip::view(Self::link_tip(&folder, address))(window, cx)
                            }
                        })
                        .on_link_click({
                            let folder = folder();
                            move |address, event, _, cx| {
                                let ClickEvent::Mouse(click) = event else {
                                    return;
                                };
                                let _ = live.update(cx, |live, cx| {
                                    live.click_link(text.clone(), &folder, address, &click.up, cx);
                                });
                            }
                        })
                        .image_source({
                            let folder = folder();
                            move |address| links::picture(address, &folder, block)
                        })
                        .style(match shape.table {
                            true => table_style(),
                            false => reply_style(),
                        })
                        .w_full();
                    let row = row.debug_selector(|| "live-answer".into());
                    #[cfg(target_os = "macos")]
                    let view = match &reading {
                        Some(r) if r.active => {
                            r.decorate(div().w_full().child(view)).into_any_element()
                        }
                        _ => view.into_any_element(),
                    };
                    match shape.table {
                        true => {
                            let tables = self.tables.clone();
                            let place = canvas(
                                |_, _, _| (),
                                move |bounds, _, _, _| tables.borrow_mut().push(bounds),
                            );
                            row.relative()
                                .child(place.absolute().size_full())
                                .child(view)
                        }
                        false => row.child(view),
                    }
                }
            },
        };
        #[cfg(target_os = "macos")]
        let content = if let Some(r) = &reading
            && index + 1 == section.end()
        {
            content.relative().child(
                r.button()
                    .icon(if r.active {
                        crate::glyph::BOX
                    } else {
                        crate::glyph::SPEAKER
                    })
                    .absolute()
                    .left(px(-33.))
                    .bottom_0()
                    .size(px(26.)),
            )
        } else {
            content
        };
        let floor = match section.key {
            Key::Item(block) if index + 1 == section.end() => {
                let above = self.drift.borrow().span(section.start..index);
                (self.reveal.floor(block) - above).max(0.)
            }
            _ => 0.,
        };
        let waits = section.key == Key::Wait;
        // Line up with the composer, which has less room beside it in a small window.
        let narrow = window.viewport_size().width < px(900.);
        let row = div()
            .flex()
            .justify_center()
            .w_full()
            .when(index == 0, |row| row.pt(px(self.drift.borrow().above())))
            .pl(px(if narrow { 38. } else { GUTTER }))
            .pr(px(GUTTER))
            .min_h(px(floor))
            .child(content);
        if waits {
            return row
                .id("waiting")
                .debug_selector(|| "waiting".into())
                .role(Role::Status)
                .aria_label(self.retry.clone().unwrap_or_else(|| {
                    if self.calls.hidden() {
                        "Thinking".into()
                    } else {
                        "Working".into()
                    }
                }))
                .into_any_element();
        }
        if matches!(section.key, Key::Prompt(_) | Key::Notice(_) | Key::Item(_))
            && section.details.is_none()
        {
            let live = cx.entity().downgrade();
            let key = section.key;
            return row
                .id(("message", index))
                .context_menu(move |menu, window, cx| {
                    // Snapshot only when the menu opens. A streaming reply can change
                    // and a virtual row can be reused before the user chooses Copy.
                    let selected = TextSelection::selected_text(window, cx);
                    let mut menu = menu;
                    if !selected.is_empty() {
                        menu = menu.item(copy_item("Copy selection", selected.clone()));
                    }
                    if let Some(view) = live.upgrade() {
                        let view = view.read(cx);
                        if let Some(section) =
                            view.sections.get(section_ix).filter(|s| s.key == key)
                        {
                            let message = section.body.source_text();
                            menu = menu.item(copy_item("Copy message", message.clone()));
                            let mut selection = None;
                            if matches!(key, Key::Item(_)) && !message.trim().is_empty() {
                                let here = view
                                    .selection
                                    .is_some_and(|span| (span.first..=span.last).contains(&index));
                                let (label, quote) = if here && !selected.trim().is_empty() {
                                    selection = Some(selected.clone());
                                    ("Cite selection", selected)
                                } else {
                                    ("Cite reply", message)
                                };
                                let source = live.clone();
                                menu = menu.item(PopupMenuItem::new(label).on_click(
                                    move |_, _, cx| {
                                        let _ =
                                            source.update(cx, |_, cx| cx.emit(Cite(quote.clone())));
                                    },
                                ));
                            }
                            #[cfg(target_os = "macos")]
                            let has_selection = selection.is_some();
                            #[cfg(target_os = "macos")]
                            if let Some(r) = &reading
                                && has_selection
                            {
                                menu = r.menu(menu, selection.as_deref(), cx);
                            }
                            if let Some(more) = &view.message_menu {
                                menu = match key {
                                    Key::Prompt((turn, None)) => {
                                        more(Message::Prompt(turn), menu, cx)
                                    }
                                    Key::Item(block) => {
                                        more(Message::Reply(block, selection), menu, cx)
                                    }
                                    _ => menu,
                                };
                            }
                            // Keep Copy, Cite, Fork together when acting on the entire reply.
                            #[cfg(target_os = "macos")]
                            if let Some(r) = &reading
                                && !has_selection
                            {
                                menu = r.menu(menu, None, cx);
                            }
                        }
                    }
                    menu
                })
                .into_any_element();
        }
        row.into_any_element()
    }

    /// Prepares the motion for a frame, before the list lays its rows out.
    fn begin(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let scale = text_size::scale(cx);
        let rescaled = std::mem::replace(&mut self.scale, scale) != scale;
        if rescaled {
            self.list.remeasure();
        }
        let resized = rescaled || self.drift.borrow().viewport().size.width != bounds.size.width;
        let jumped = self.land(bounds, window, cx);
        let mouse = window.mouse_position();
        let height = f32::from(bounds.size.height);
        let frame = Frame {
            now: cx.background_executor().now(),
            focus_y: match bounds.contains(&mouse) {
                true => f32::from(mouse.y - bounds.top()),
                false => height * 0.45,
            },
            following: self.list.is_following_tail(),
            still: self.scrub.is_some() || resized || jumped || reduce_motion(cx),
        };
        self.drift.borrow_mut().begin(bounds, frame);
        if resized {
            let bands = self.bands(0..self.list.item_count());
            self.drift.borrow_mut().replace_all(bands);
        }
    }

    /// Whether the mouse button went down at the same place in the conversation. Text that has
    /// moved there since is not what the user pressed.
    fn pressed_at(&self, up: Point<Pixels>) -> bool {
        let offset = px(self.drift.borrow().offset());
        self.pressed.is_some_and(|down| {
            let way = up + point(px(0.), offset) - down;
            way.x.abs() < px(4.) && way.y.abs() < px(4.)
        })
    }

    fn press(&mut self, event: &MouseDownEvent) {
        let drift = self.drift.borrow();
        self.pressed = Some(event.position + point(px(0.), px(drift.offset())));
        let bounds = drift.viewport();
        let extends = event.modifiers.shift;
        if event.button != MouseButton::Left || drift.drawn().is_empty() {
            return;
        }
        if !bounds.contains(&event.position) {
            self.selection = self.selection.filter(|_| extends);
        } else if event.position.x < bounds.right() - px(MAP_WIDTH) {
            let row = drift.row_near(event.position.y);
            let mut selection = self.selection.filter(|_| extends).unwrap_or(Selection {
                first: row,
                last: row,
                dragging: true,
            });
            selection.dragging = true;
            selection.reach(row);
            self.selection = Some(selection);
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(selection) = &mut self.selection {
            selection.dragging = false;
        }
        if self.scrub.take().is_some() {
            cx.notify();
        }
    }

    /// The selected rows that the list does not draw in this frame.
    fn held(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<(usize, AnyElement)> {
        let Some(selection) = &mut self.selection else {
            return Vec::new();
        };
        let (drawn, count) = (self.drift.borrow().drawn(), self.drift.borrow().len());
        if selection.dragging {
            let mouse = window.mouse_position();
            selection.reach(self.drift.borrow().row_near(mouse.y));
        } else if !TextSelection::has_selection(window, cx) {
            self.selection = None;
            return Vec::new();
        }
        // A press between two rows can belong to either.
        let first = selection.first.saturating_sub(1);
        (first..count.min(selection.last + 2))
            .filter(|row| !drawn.contains(row))
            .map(|row| (row, self.row(row, window, cx)))
            .collect()
    }

    /// The place in the conversation that the map shows at `mouse`.
    fn map_position(&self, mouse: Point<Pixels>) -> f32 {
        let drift = self.drift.borrow();
        let bounds = drift.viewport();
        let track = (f32::from(bounds.size.height) - 2. * MAP_INSET).max(1.);
        (f32::from(mouse.y - bounds.top()) - MAP_INSET) / track * drift.total()
    }

    fn grab_map(&mut self, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        read_aloud::scroll_away(cx.entity_id(), cx);
        let distance = self.map_position(mouse) - self.drift.borrow().offset();
        let height = f32::from(self.drift.borrow().viewport().size.height);
        // Outside the part on screen, the click jumps there.
        self.scrub = Some(if (0. ..=height).contains(&distance) {
            distance
        } else {
            height / 2.
        });
        self.drag_map(mouse, cx);
    }

    fn drag_map(&mut self, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(grab) = self.scrub else { return };
        let offset = self.map_position(mouse) - grab;
        let drift = self.drift.borrow();
        if offset >= drift.limit() {
            self.list.set_follow_mode(FollowMode::Tail);
        } else {
            self.list.scroll_to(drift.list_offset(offset.max(0.)));
        }
        cx.notify();
    }

    /// The prompt whose turn the mouse points at in the map.
    fn map_hint(&self, mouse: Point<Pixels>) -> Option<impl IntoElement + use<>> {
        let drift = self.drift.borrow();
        let bounds = drift.viewport();
        let height = f32::from(bounds.size.height);
        if drift.limit() == 0.
            || height <= 2. * MAP_INSET
            || !bounds.contains(&mouse)
            || mouse.x < bounds.right() - px(MAP_WIDTH)
        {
            return None;
        }
        let row = drift.row_at(self.map_position(mouse));
        let here = self.sections.partition_point(|s| s.start <= row);
        let prompt = self.sections[..here]
            .iter()
            .rfind(|s| matches!(s.key, Key::Prompt(_)))?;
        let title = prompt.body.part(0);
        let title = title.lines().find(|line| !line.trim().is_empty())?.trim();
        let y = f32::from(mouse.y - bounds.top()).clamp(MAP_INSET, height - MAP_INSET);
        Some(
            div()
                .debug_selector(|| "map-hint".into())
                .absolute()
                .right(px(6.))
                .top(px(y - 14.))
                .h(px(28.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .max_w(px(320.))
                        .truncate()
                        .rounded(px(8.))
                        .px(px(10.))
                        .py(px(5.))
                        .bg(ui::RAISED)
                        .text_color(ui::STRONG)
                        .text_size(ui::pt(12.))
                        .line_height(ui::pt(18.))
                        .child(SharedString::from(title.to_owned())),
                )
                .child(div().h(px(2.)).w(px(31.)).bg(ui::ACCENT)),
        )
    }

    /// Draws the map, and starts each frame of motion because it comes before the list.
    fn map(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let drift = self.drift.clone();
        let column = COLUMN * text_size::scale(cx);
        let marks = self.match_rows();
        let drag = cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            if event.dragging() {
                this.drag_map(event.position, cx);
            } else {
                // The button can come up where this window does not hear of it.
                this.release(cx);
            }
        });
        let press = cx.listener(|this, event: &MouseDownEvent, _, _| this.press(event));
        let release = cx.listener(|this, _: &MouseUpEvent, _, cx| this.release(cx));
        canvas(
            move |bounds, window, cx| view.update(cx, |live, cx| live.begin(bounds, window, cx)),
            move |bounds, _, window, cx| {
                let width = f32::from(bounds.size.width);
                let gutter = ((width - column) / 2.).max(GUTTER);
                let rail = Bounds::from_corners(
                    point(bounds.right() - px(gutter), bounds.top()),
                    bounds.bottom_right(),
                );
                let mouse = window.mouse_position();
                let hovered = bounds.contains(&mouse)
                    && mouse.x >= bounds.right() - px(MAP_WIDTH)
                    && !reduce_motion(cx);
                drift.borrow().paint(rail, hovered, window);
                drift.borrow().paint_marks(&marks, rail, window);
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        press(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        drag(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        release(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }
}

fn copy_item(label: &'static str, text: String) -> PopupMenuItem {
    PopupMenuItem::new(label).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
}

impl Render for Live {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        {
            self.reading_visible = Some(read_aloud::Visible::mount(
                ("read-aloud", cx.entity_id()),
                window,
                cx,
            ));
        }
        self.tail = None;
        self.advance(window, cx);
        let above = self.drift.borrow_mut().prepare(
            &self.list,
            self.jump.is_some(),
            self.working.is_some(),
        );
        let page = Page {
            list: list(self.list.clone(), {
                let (view, drift) = (cx.entity(), self.drift.clone());
                move |index, window, cx| {
                    let row = view.update(cx, |live, cx| live.row(index, window, cx));
                    let drift = drift.clone();
                    Drifting { index, row, drift }.into_any_element()
                }
            })
            .size_full()
            .pb(px(20. + OVERSCAN))
            .into_any_element(),
            held: self.selection.is_some().then(|| {
                let view = cx.entity();
                Box::new(move |window: &mut Window, cx: &mut App| {
                    view.update(cx, |live, cx| live.held(window, cx))
                }) as Box<_>
            }),
            drift: self.drift.clone(),
        };
        let transcript = div()
            .debug_selector(|| "live-transcript".into())
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(self.map(cx))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-above))
                    .bottom(px(-OVERSCAN))
                    .child(page),
            )
            .children(self.overlay(cx))
            .children(self.map_hint(window.mouse_position()))
            .when(self.drift.borrow().limit() > 0., |el| {
                el.child(
                    div()
                        .id("map")
                        .debug_selector(|| "map".into())
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .w(px(MAP_WIDTH))
                        .cursor(CursorStyle::ResizeUpDown)
                        .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
                        .on_hover(cx.listener(|_, _, _, cx| cx.notify()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                this.grab_map(event.position, cx);
                                cx.stop_propagation();
                            }),
                        ),
                )
            })
            .children(self.find_bar(cx))
            .children(self.asked_card(cx).map(|card| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(48.))
                    .flex()
                    .justify_center()
                    .child(card)
            }))
            .when(!self.list.is_following_tail() && self.more_below(), |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(8.))
                        .flex()
                        .justify_center()
                        .child(
                            // Words scroll by behind it, so it has a ground of its own.
                            div().rounded_full().bg(ui::RAISED).shadow_md().child(
                                button("latest", "↓  Latest")
                                    .name("Go to the end")
                                    .rounded_full()
                                    .acts_on(Fixed)
                                    .on_click(cx.listener(|this, _, _, cx| this.follow(cx))),
                            ),
                        ),
                )
            });
        #[cfg(target_os = "macos")]
        if let Some(player) = read_aloud::player(cx.entity_id(), cx) {
            let owner = cx.entity_id();
            return div()
                .flex()
                .flex_col()
                .size_full()
                .min_h_0()
                .child(
                    transcript
                        .flex_1()
                        .on_scroll(move |_, _, cx| read_aloud::scroll_away(owner, cx)),
                )
                .child(player);
        }
        transcript
    }
}

/// Marks what a search found in a row of a reply.
fn mark(
    state: &mut TextViewState,
    shown: &Shown,
    found: &[Found],
    cx: &mut Context<TextViewState>,
) {
    let text = state.rendered_text();
    let marks = found.iter().filter_map(|(place, here)| {
        let source = shown.at(place.start, Side::After)..shown.at(place.end, Side::Before);
        let place = text.range_for_source(source)?;
        Some(RangeHighlight::new(place, found_ground(*here)))
    });
    let marks: Vec<_> = marks.collect();
    // Places that no longer fit the text are not worth a word.
    let _ = state.set_range_highlights(marks, cx);
}

/// The library gives code a size in pixels, which would stay when the text around it grows.
fn reply_style() -> TextViewStyle {
    TextViewStyle::default().code_block(StyleRefinement::default().text_size(ui::pt(13.)))
}

/// A table that is too wide scrolls, instead of breaking the numbers in its cells.
fn table_style() -> TextViewStyle {
    let mut table = StyleRefinement::default();
    table.overflow.x = Some(Overflow::Scroll);
    reply_style()
        .table(table)
        .table_cell(StyleRefinement::default().text_color(ui::TEXT))
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod film;
#[cfg(test)]
mod reading_tests;
#[cfg(test)]
mod reveal_tests;
#[cfg(test)]
mod tests;
