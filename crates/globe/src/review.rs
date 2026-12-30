//! One review belongs to one checkout for its whole lifetime.
use crate::{
    chat::{Starts, starts},
    diff_find::Finder,
    live::OpenFile,
    split_diff::Mode,
    text_size::{self, TextSize},
};
use globe_core::{
    git::{self, Area, Change, Changes, HistoryEntry, Lines, Preview, Stop, Target, Workspace},
    readable::visible,
};
use globe_engine::{
    engine::ThreadHandle,
    thread::{LookBack, TurnChanges},
};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use std::{collections::HashMap, path::Path, path::PathBuf, sync::Arc};

pub(crate) mod comments;
mod find;
mod history;
mod keyboard;
pub(crate) mod patch;
mod view;
mod working;
use history::Picker;
use patch::Patch;
pub(crate) use view::counts;
pub(crate) use working::OpenWorking;

pub(crate) struct Closed;
impl EventEmitter<Closed> for Review {}

/// The folder is on another branch than the thread knows.
pub(crate) struct Renamed;
impl EventEmitter<Renamed> for Review {}

/// The user has seen enough, and wants it in the project. The chat asks about that.
pub(crate) struct Adding;
impl EventEmitter<Adding> for Review {}

/// Lines with what the user has to say about them, for the composer.
pub(crate) struct Quote(pub String);
impl EventEmitter<Quote> for Review {}

/// All that would be in a [`Quote`] now, after each change to it.
#[derive(Clone, Default)]
pub(crate) struct Commented {
    pub count: usize,
    pub text: String,
}
impl EventEmitter<Commented> for Review {}

pub(crate) struct Review {
    place: Workspace,
    /// Around the whole page. The list has the focus unless someone types.
    page: FocusHandle,
    focus: FocusHandle,
    message: Entity<TextareaState>,
    filter: Entity<InputState>,
    finder: Option<Entity<Finder>>,
    layout: Mode,
    /// Scroll once the text has wrapped to the width of the new column.
    reveal_in_line: Option<Reveal>,
    /// The rows of the list: the files that match the filter, under headings.
    rows: Vec<Row>,
    files: UniformListScrollHandle,
    lines: ListState,
    snapshot: Option<Snapshot>,
    /// Reads the text of the selected file. Selecting another one drops it.
    reading: Option<Task<()>>,
    phase: Phase,
    revision: usize,
    notice: Option<Result<String, String>>,
    notice_scroll: ScrollHandle,
    comments: comments::Comments,
    /// The project lacks something of this, as the chat knew when it opened the page.
    pub adds: bool,
    thread: Option<ThreadHandle>,
    earlier: Option<LookBack>,
    turns: Vec<TurnChanges>,
    picker_scroll: UniformListScrollHandle,
    source: Source,
    /// The user comes back to this page, until its list is read again.
    back: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reveal {
    Word(usize),
    Comment,
}

#[derive(Clone)]
enum Source {
    Current,
    Since(LookBack),
    Turn(Arc<TurnChanges>),
    Commit(HistoryEntry),
}

impl Source {
    fn from_turn(turn: TurnChanges) -> Self {
        Self::Turn(Arc::new(turn))
    }

    fn turn(&self) -> Option<usize> {
        match self {
            Self::Turn(turn) => Some(turn.number),
            _ => None,
        }
    }
}

enum Phase {
    Ready,
    Choosing(Picker),
    Confirm {
        job: Job,
        title: &'static str,
        question: String,
    },
    Reading,
    Writing(Stop),
}

#[derive(Clone)]
enum Job {
    Refresh,
    Stage(Vec<Change>),
    Unstage(Vec<Change>),
    Discard(Change),
    Commit(SharedString, Arc<Changes>),
    Merge(Arc<Changes>),
    Push(Arc<Changes>),
}

/// The height of a line that doesn't wrap, which the list expects of those that
/// weren't on screen yet. Otherwise it couldn't scroll up by a page.
const LINE: f32 = 20.;

/// The parts of the list, in their order.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Conflict,
    Unstaged,
    Staged,
    Committed,
    Since,
}

impl Part {
    fn of(file: &Change) -> Self {
        match file.area {
            Area::Working if file.kind == 'U' => Self::Conflict,
            Area::Working => Self::Unstaged,
            Area::Staged => Self::Staged,
            Area::Committed => Self::Committed,
            Area::Since => Self::Since,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Conflict => "In conflict",
            Self::Unstaged => "Not staged",
            Self::Staged => "Staged",
            Self::Committed => "Committed",
            Self::Since => "Since then",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Heading(Part),
    /// The place of the file among all changes.
    File(usize),
}

struct Snapshot {
    changes: Listing,
    /// Something of all the work isn't merged, also where only a part is shown.
    unmerged: bool,
    /// The repository around the project, if that is only a folder in it. The list has
    /// all of it, because a commit takes all that is staged.
    around: Option<String>,
    /// The selected file, unless the filter leaves none to select.
    index: Option<usize>,
    body: Body,
    working: Option<OpenFile>,
}

/// Only a live checkout can supply the inputs for a commit, push or merge.
enum Listing {
    Current(Arc<Changes>),
    ReadOnly {
        files: Vec<Change>,
        branch: Option<String>,
    },
}

impl Listing {
    fn files(&self) -> &[Change] {
        match self {
            Self::Current(changes) => &changes.files,
            Self::ReadOnly { files, .. } => files,
        }
    }

    fn files_mut(&mut self) -> &mut [Change] {
        match self {
            Self::Current(changes) => &mut Arc::make_mut(changes).files,
            Self::ReadOnly { files, .. } => files,
        }
    }

    fn current(&self) -> Option<&Arc<Changes>> {
        match self {
            Self::Current(changes) => Some(changes),
            Self::ReadOnly { .. } => None,
        }
    }

    fn branch(&self) -> Option<&String> {
        match self {
            Self::Current(changes) => changes.branch.as_ref(),
            Self::ReadOnly { branch, .. } => branch.as_ref(),
        }
    }
}

/// What the right side shows of the selected file.
#[derive(PartialEq)]
enum Body {
    Reading,
    Patch(Patch),
    /// Why there are no lines to show.
    Note(String),
    Failed(String),
}

impl Body {
    /// Reads a change, and returns it as it is now with what there is to show.
    /// That is what Stage and Discard may touch.
    fn read(place: &Workspace, file: &Change) -> (Option<Change>, Self, Option<OpenFile>) {
        match git::diff(place, file) {
            Ok(Preview { change, patch }) => {
                let body = match patch {
                    Ok(text) => Self::Patch(Patch::new(&change.path, &text)),
                    Err(why) => Self::Note(why),
                };
                let working = working::file(place, &change, &body);
                (Some(change), body, working)
            }
            Err(why) => (None, Self::Failed(why), None),
        }
    }

    fn rows(&self, layout: Mode) -> usize {
        match self {
            Self::Patch(patch) => patch.split.count(layout),
            _ => 0,
        }
    }
}

type Place = (Area, PathBuf);

fn place(file: &Change) -> Place {
    (file.area, file.path.clone())
}

/// Which file to select once the list has loaded again.
#[derive(Default)]
struct Follow {
    here: Option<Place>,
    /// The other files of the same part, the next ones first.
    near: Vec<Place>,
    /// The job takes the selected file away from its part. If that worked, the
    /// next one that needs the user is selected.
    leaves: bool,
    words: Vec<String>,
    /// What changed in the meantime comes before the selected file.
    back: bool,
}

impl Follow {
    fn find(&self, files: &[Change], left: bool) -> Option<usize> {
        let places: HashMap<_, _> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (place(f), i))
            .collect();
        let near = || {
            self.near
                .iter()
                .find_map(|place| places.get(place).copied())
        };
        let here = || {
            let here = self.here.as_ref()?;
            let anywhere = || files.iter().position(|file| file.path == here.1);
            places.get(here).copied().or_else(anywhere)
        };
        let found = match left {
            true => near().or_else(here),
            false => here().or_else(near),
        };
        // A file that the filter hides must not be what the keys act on.
        found.or_else(|| files.iter().position(|file| matches(file, &self.words)))
    }
}

/// Whether the filter shows this file.
fn matches(file: &Change, words: &[String]) -> bool {
    let path = file.path.to_string_lossy().to_lowercase();
    words.iter().all(|word| path.contains(word))
}

impl Snapshot {
    /// Reads the list again after a job.
    fn load(
        place: &Workspace,
        job: &Job,
        worked: bool,
        before: Option<&Changes>,
        follow: &Follow,
        source: &Source,
    ) -> Result<Self, String> {
        let historical = |files| {
            (
                Listing::ReadOnly {
                    files,
                    branch: None,
                },
                false,
            )
        };
        let (mut changes, unmerged) = match source {
            Source::Current => {
                let changes = match (job.touches(), before) {
                    (Some(files), Some(before)) => git::recheck(place, before, files)?,
                    _ => git::changes(place)?,
                };
                let unmerged = changes.unmerged().next().is_some();
                (Listing::Current(Arc::new(changes)), unmerged)
            }
            Source::Since(then) => {
                let target = copy(place).ok_or("This thread has no copy to compare.")?;
                let changes = git::changes(place)?;
                let unmerged = changes.unmerged().next().is_some();
                let branch = changes.branch;
                let files = git::since(target, &then.kept, &then.stores, &Stop::default())?;
                (Listing::ReadOnly { files, branch }, unmerged)
            }
            Source::Turn(turn) => {
                let target = copy(place).ok_or("This thread has no copy to compare.")?;
                let unavailable = |why: &str| format!("Turn {} is unavailable. {why}", turn.number);
                let (start, end) = turn.snapshots.as_ref().map_err(|why| unavailable(why))?;
                let (files, _) =
                    git::during_turn(target, start, end, &turn.stores, &Stop::default())
                        .map_err(|why| unavailable(&why))?;
                historical(files)
            }
            Source::Commit(entry) => {
                historical(git::commit_changes(place, entry, &Stop::default())?)
            }
        };
        let known = |file: &Change| {
            let mut before = before.iter().flat_map(|before| &before.files);
            before.any(|old| old == file)
        };
        let news = |file: &Change| file.area == Area::Working && !known(file);
        let news = follow.back.then(|| changes.files().iter().position(news));
        let index = news.flatten();
        let index = index.or_else(|| follow.find(changes.files(), follow.leaves && worked));
        let selected = index.and_then(|index| changes.files_mut().get_mut(index));
        let (body, working) = match selected {
            Some(file) => {
                let (now, body, working) = Body::read(place, file);
                *file = now.unwrap_or_else(|| file.clone());
                (body, working)
            }
            None => (Body::Patch(Patch::default()), None),
        };
        #[expect(clippy::disallowed_methods, reason = "it runs in the background")]
        let around = match place {
            Workspace::Project(path) => git::checkout_root(path).filter(|root| root != path),
            Workspace::Worktree(_) | Workspace::Repository(_) => None,
        };
        let around = around.and_then(|root| Some(root.file_name()?.to_string_lossy().into()));
        Ok(Self {
            around,
            unmerged,
            changes,
            index,
            body,
            working,
        })
    }

    fn file(&self) -> Option<&Change> {
        self.changes.files().get(self.index?)
    }

    fn in_conflict(&self) -> impl Iterator<Item = &Path> {
        let files = self.changes.files().iter();
        files
            .filter(|file| Part::of(file) == Part::Conflict)
            .map(|file| &*file.path)
    }
}

/// The lines that all of these add and remove.
pub(crate) fn total<'a>(files: impl IntoIterator<Item = &'a Change>) -> Lines {
    let mut total = Lines::default();
    for lines in files.into_iter().filter_map(|file| file.lines) {
        total.added += lines.added;
        total.removed += lines.removed;
    }
    total
}

fn count(files: usize) -> String {
    match files {
        1 => "1 file".into(),
        _ => format!("{files} files"),
    }
}

/// A path that shows every character it has.
fn name(path: &Path) -> String {
    match path.to_str() {
        Some(path) => visible(path).replace('\n', "\\n").replace('\t', "\\t"),
        None => format!("{path:?}"),
    }
}

/// The name of a single file, or how many there are.
fn names(files: &[Change]) -> String {
    match files {
        [file] => name(&file.path),
        _ => count(files.len()),
    }
}

/// A warning for a question, when these files still hold conflict markers.
fn marked(changes: &Changes, area: Area) -> String {
    let marked = changes.markers.iter().filter(|(place, _)| *place == area);
    let names: Vec<_> = marked.map(|(_, path)| name(path)).collect();
    if names.is_empty() {
        return String::new();
    }
    format!("Conflict markers are still in {}. ", names.join(", "))
}

impl Job {
    /// The files that it changes, if it changes nothing else.
    fn touches(&self) -> Option<&[Change]> {
        match self {
            Self::Stage(files) | Self::Unstage(files) => Some(files),
            Self::Discard(file) => Some(std::slice::from_ref(file)),
            _ => None,
        }
    }

    fn apply(&self, place: &Workspace, stop: &Stop) -> Option<Result<String, String>> {
        Some(match self {
            Self::Refresh => return None,
            Self::Stage(files) => {
                git::stage(place, files).map(|_| format!("Staged {}.", names(files)))
            }
            Self::Unstage(files) => {
                git::unstage(place, files).map(|_| format!("Unstaged {}.", names(files)))
            }
            Self::Discard(file) => git::discard(place, file).map(|_| match file.kind {
                '?' => format!("Deleted {}.", name(&file.path)),
                'R' => format!("Moved {} back.", name(&file.path)),
                _ => format!("Discarded the changes to {}.", name(&file.path)),
            }),
            Self::Commit(message, changes) => {
                let staged = changes.files.iter().filter(|f| f.area == Area::Staged);
                let staged = count(staged.count());
                git::commit(place, message, changes, stop).map(|_| format!("Committed {staged}."))
            }
            Self::Merge(changes) => {
                let merged = git::merge(copy(place)?, changes, None, stop);
                merged.map(|_| "Merged into the base branch.".into())
            }
            Self::Push(changes) => {
                let pushed = git::push(place, changes, stop);
                pushed.map(|_| "Pushed branch to origin.".into())
            }
        })
    }

    /// Whether it has Git run a file that is new there.
    fn starts_files(&self, place: &Workspace) -> bool {
        let there = |changes, there| !started(changes, there).is_empty();
        match self {
            Self::Commit(_, changes) | Self::Push(changes) if copy(place).is_none() => {
                there(changes, Starts::Here)
            }
            Self::Commit(_, changes) | Self::Push(changes) => there(changes, Starts::Copy),
            Self::Merge(changes) => there(changes, Starts::There),
            _ => false,
        }
    }

    /// The question to ask first, if there is one. `words` are the filter's.
    fn confirmation(&self, place: &Workspace, words: &[String]) -> Option<(&'static str, String)> {
        Some(match self {
            Self::Discard(file) => {
                let path = name(&file.path);
                // In a copy, everything is the thread's.
                let whose = match copy(place) {
                    Some(_) => "",
                    None => " It can be your own work, not the agent’s.",
                };
                match (file.kind, &file.from) {
                    ('?', _) => (
                        "Delete",
                        format!("Delete the new file {path} for good?{whose}"),
                    ),
                    (_, Some(from)) => {
                        ("Move back", format!("Move {path} back to {}?", name(from)))
                    }
                    ('D', _) => ("Restore", format!("Bring back the deleted file {path}?")),
                    _ => (
                        "Discard",
                        format!("Discard the unstaged changes to {path} for good?{whose}"),
                    ),
                }
            }
            Self::Commit(_, changes) => {
                let staged = changes.files.iter().filter(|f| f.area == Area::Staged);
                let staged: Vec<_> = staged.collect();
                let hidden = staged.iter().filter(|file| !matches(file, words));
                let hides = match hidden.collect::<Vec<_>>()[..] {
                    [] => String::new(),
                    [file] => {
                        format!("The filter hides {}, which is staged. ", name(&file.path))
                    }
                    ref files => format!("The filter hides {} staged files. ", files.len()),
                };
                let runs = match copy(place) {
                    Some(_) => started(changes, Starts::Copy),
                    None => started(changes, Starts::Here),
                };
                let warning = format!("{runs}{}", marked(changes, Area::Staged));
                let ask = match (warning.is_empty(), staged.len()) {
                    (true, _) if hides.is_empty() => return None,
                    (true, 1) => "Commit it?".into(),
                    (true, all) => format!("Commit all {all}?"),
                    (false, _) => "Commit anyway?".into(),
                };
                ("Commit", format!("{hides}{warning}{ask}"))
            }
            Self::Merge(changes) => (
                "Merge",
                format!(
                    "{}{}{}Merge {} at {} into {} in the original checkout?",
                    started(changes, Starts::There),
                    secrets(changes),
                    marked(changes, Area::Committed),
                    changes.branch.as_deref()?,
                    &changes.head[..8],
                    copy(place)?.tree.base.as_deref()?
                ),
            ),
            Self::Push(changes) => {
                let branch = changes.branch.as_deref()?;
                let starts = if copy(place).is_some() {
                    Starts::Copy
                } else {
                    Starts::Here
                };
                (
                    "Push",
                    format!(
                        "{}{}{}{}Push {branch} at {} to origin/{branch}?",
                        started(changes, starts),
                        workflows(changes),
                        secrets(changes),
                        marked(changes, Area::Committed),
                        changes.head.get(..8)?
                    ),
                )
            }
            _ => return None,
        })
    }
}

/// The thread's copy of the project, if that is what this is about. The project's own
/// folder also has what the user and other threads did there.
fn copy(place: &Workspace) -> Option<&Target> {
    match place {
        Workspace::Worktree(target) => Some(target),
        Workspace::Project(_) | Workspace::Repository(_) => None,
    }
}

/// What to say about files that Git runs by itself.
fn started(changes: &Changes, place: Starts) -> String {
    let said = starts(&changes.runs, place).into_iter();
    said.map(|said| format!("{said} ")).collect()
}

/// GitHub runs these by itself as soon as they are there.
fn workflows(changes: &Changes) -> String {
    let run =
        |path: &Path| path.starts_with(".github/workflows") || path.starts_with(".github/actions");
    let files = changes
        .files
        .iter()
        .filter(|file| file.area == Area::Committed && file.kind != 'D' && run(&file.path));
    let names: Vec<_> = files.map(|file| name(&file.path)).collect();
    match names.len() {
        0 => String::new(),
        1..=3 => format!("GitHub can run {} once this is pushed. ", names.join(", ")),
        count => format!("GitHub can run {count} changed workflows once this is pushed. "),
    }
}

/// What to say about passwords before the commits leave the thread's copy.
fn secrets(changes: &Changes) -> String {
    let said = crate::chat::secrets_in_commits(changes);
    said.map(|said| format!("{said} ")).unwrap_or_default()
}

impl Review {
    pub fn new(
        place: Workspace,
        thread: Option<ThreadHandle>,
        turn: Option<TurnChanges>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 5)
                .placeholder("Commit message")
        });
        cx.subscribe(&message, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files"));
        cx.subscribe(&filter, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.filtered(cx),
            InputEvent::Blur => cx.notify(),
            _ => {}
        })
        .detach();
        let mut review = Self {
            place,
            page: cx.focus_handle(),
            focus: cx.focus_handle().tab_stop(true),
            message,
            filter,
            finder: None,
            layout: Mode::default(),
            reveal_in_line: None,
            rows: Vec::new(),
            files: UniformListScrollHandle::new(),
            lines: ListState::new(0, ListAlignment::Top, px(60.)),
            snapshot: None,
            reading: None,
            phase: Phase::Ready,
            revision: 0,
            notice: None,
            notice_scroll: ScrollHandle::new(),
            comments: comments::Comments::default(),
            adds: false,
            thread,
            earlier: None,
            turns: Vec::new(),
            picker_scroll: UniformListScrollHandle::new(),
            source: turn.map_or(Source::Current, Source::from_turn),
            back: false,
        };
        cx.observe_global::<TextSize>(|review, _| review.lines.remeasure())
            .detach();
        review.start(Job::Refresh, window, cx);
        review
    }

    /// Shows the page again, with the message and the place that were left. What is new
    /// since then comes first.
    pub fn reopen(
        &mut self,
        place: Workspace,
        turn: Option<TurnChanges>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if turn.is_some() || self.place.path() != place.path() {
            self.keep_comment(cx);
            self.source = turn.map_or(Source::Current, Source::from_turn);
            self.clear_snapshot(cx);
        }
        self.place = place;
        // Whoever is writing a comment goes on with that.
        self.back = self.comments.field().is_none();
        self.start(Job::Refresh, window, cx);
    }

    /// "since your last message", or since an earlier one by its first words.
    fn since(&self) -> String {
        let said = self.earlier.as_ref().and_then(|then| then.said.as_deref());
        said.map_or_else(
            || "since your last message".into(),
            |said| format!("since “{said}”"),
        )
    }

    pub(crate) fn workspace(&self) -> &Workspace {
        &self.place
    }

    pub(crate) fn with_repository(&self, text: &str) -> String {
        if !text.is_empty() && matches!(self.place, Workspace::Repository(_)) {
            let path = self.place.path();
            format!("Repository {}\n\n{text}", visible(&path.to_string_lossy()))
        } else {
            text.into()
        }
    }

    fn history(&mut self) {
        if let Some(thread) = &self.thread
            && !matches!(self.place, Workspace::Repository(_))
        {
            (self.earlier, self.turns) = thread.read(|t| (t.look_back(), t.turn_changes()));
        }
    }

    fn look_at(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Ready | Phase::Choosing(_)) {
            return;
        }
        self.keep_comment(cx);
        self.focus.focus(window, cx);
        self.source = source;
        self.start(Job::Refresh, window, cx);
        // A slow read must not put today's files under yesterday's heading.
        self.clear_snapshot(cx);
    }

    fn clear_snapshot(&mut self, cx: &mut Context<Self>) {
        let old = self.snapshot.take();
        cx.background_spawn(async move { drop(old) }).detach();
        self.rows.clear();
        self.lines.reset(0);
    }

    fn switch_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.layout;
        self.layout = previous.next();
        self.reveal_in_line = None;
        if let Some(snapshot) = &self.snapshot
            && let Body::Patch(patch) = &snapshot.body
        {
            let mut top = self.lines.logical_scroll_top();
            let last = patch.split.count(previous).saturating_sub(1);
            let source = if let Some(row) = self.editing_row(snapshot, patch, window, cx) {
                self.reveal_in_line = Some(Reveal::Comment);
                Some(row)
            } else {
                patch.split.original(previous, top.item_ix.min(last))
            };
            let height = px(LINE * text_size::scale(cx));
            self.lines
                .reset_with_uniform_height(patch.split.count(self.layout), height);
            if let Some(item) = source.and_then(|i| patch.split.display(self.layout, i)) {
                top.item_ix = item;
                // A large offset in a wrapped line may skip the whole new row.
                if top.offset_in_item >= height || self.reveal_in_line.is_some() {
                    top.offset_in_item = px(0.);
                }
                self.lines.scroll_to(top);
            }
        }
        self.reveal_match(cx);
        cx.notify();
    }

    /// The comment that is being written, or the list. There, letters stage and commit.
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        let file = self.snapshot.as_ref().and_then(Snapshot::file);
        let writing = self.comments.field().filter(|_| {
            let files = self.snapshot.iter().flat_map(|s| s.changes.files());
            self.comments.in_view(file, files, self.source.historical())
        });
        writing.map_or_else(|| self.focus.clone(), |field| field.focus_handle(cx))
    }

    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Writing(_))
    }

    pub(crate) fn has_commit_message(&self, cx: &App) -> bool {
        !self.message.read(cx).value().trim().is_empty()
    }

    /// The selected file with its part of the list, and the message.
    #[cfg(test)]
    pub(crate) fn place(&self, cx: &App) -> (String, String) {
        let file = self.snapshot.as_ref().and_then(Snapshot::file);
        let file = file.map(|file| format!("{} {}", Part::of(file).title(), name(&file.path)));
        let message = self.message.read(cx).value().to_string();
        (file.unwrap_or_default(), message)
    }

    fn set_phase(&mut self, phase: Phase, cx: &mut Context<Self>) {
        // Invalidate both GPUI's pressed button and its listener on every transition.
        self.revision += 1;
        self.finder = None;
        self.phase = phase;
        cx.notify();
    }

    /// Builds the rows of the list from the changes and the filter.
    fn arrange(&mut self, cx: &App) {
        self.rows.clear();
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let words = self.words(cx);
        let mut part = None;
        for (index, file) in snapshot.changes.files().iter().enumerate() {
            let (of, shown) = (Part::of(file), matches(file, &words));
            // A commit takes the staged files, whether or not the filter shows them.
            if (shown || of == Part::Staged) && part.replace(of) != Some(of) {
                self.rows.push(Row::Heading(of));
            }
            if shown {
                self.rows.push(Row::File(index));
            }
        }
    }

    /// The words of the filter, which a path has to have all of.
    fn words(&self, cx: &App) -> Vec<String> {
        let filter = self.filter.read(cx).value().to_lowercase();
        filter.split_whitespace().map(str::to_owned).collect()
    }

    /// The files in the list, by their place among all changes.
    fn listed(&self) -> impl Iterator<Item = usize> {
        self.rows.iter().filter_map(|row| match row {
            Row::File(index) => Some(*index),
            Row::Heading(_) => None,
        })
    }

    /// Shows what another filter leaves.
    fn filtered(&mut self, cx: &mut Context<Self>) {
        self.finder = None;
        self.arrange(cx);
        let none = |snapshot: &Snapshot| snapshot.index.is_none();
        if self.snapshot.as_ref().is_some_and(none) {
            self.step(true, cx);
        }
        self.reveal();
        cx.notify();
    }

    /// Brings the selected file into view.
    fn reveal(&self) {
        let index = self.snapshot.as_ref().and_then(|snapshot| snapshot.index);
        let at = |row: &Row| matches!(row, Row::File(i) if Some(*i) == index);
        if let Some(row) = self.rows.iter().position(at) {
            // The heading above the first file of a part belongs to it.
            let heading = row > 0 && matches!(self.rows[row - 1], Row::Heading(_));
            if heading {
                self.files.scroll_to_item(row - 1, ScrollStrategy::Nearest);
            } else {
                self.files.scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
    }

    /// Shows another file. The one that was still being read is dropped, so that
    /// a held key isn't held up by Git.
    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        if !matches!(self.phase, Phase::Ready) || snapshot.index == Some(index) {
            return;
        }
        let Some(file) = snapshot.changes.files().get(index).cloned() else {
            return;
        };
        snapshot.index = Some(index);
        snapshot.body = Body::Reading;
        snapshot.working = None;
        // Its field goes with the line, and the words stay.
        self.keep_comment(cx);
        self.lines.reset(0);
        self.revision += 1;
        self.reveal();
        let place = self.place.clone();
        self.reading = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_spawn(async move { Body::read(&place, &file) });
            let (now, body, working) = read.await;
            let _ = this.update(cx, |review, cx| {
                review.reading = None;
                review.revision += 1;
                if let Some(snapshot) = &mut review.snapshot {
                    if let Some(now) = now {
                        snapshot.changes.files_mut()[index] = now;
                    }
                    let line = px(LINE * text_size::scale(cx));
                    review
                        .lines
                        .reset_with_uniform_height(body.rows(review.layout), line);
                    snapshot.body = body;
                    snapshot.working = working;
                }
                review.settle_comments();
                review.reveal_match(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Where the selection goes when this job is done.
    fn follow(&self, job: &Job, cx: &App) -> Follow {
        let words = self.words(cx);
        let snapshot = self.snapshot.as_ref();
        let Some((snapshot, file)) = snapshot.and_then(|s| Some((s, s.file()?))) else {
            return Follow {
                words,
                back: self.back,
                ..Follow::default()
            };
        };
        let files = snapshot.changes.files();
        let shown = self.listed();
        if matches!(job, Job::Commit(..)) {
            let rest = shown.filter(|i| files[*i].area == Area::Working);
            return Follow {
                here: Some(place(file)),
                near: rest.map(|i| place(&files[i])).collect(),
                leaves: file.area == Area::Staged,
                words,
                back: self.back,
            };
        }
        let same = shown.filter(|i| files[*i].area == file.area);
        let (before, after): (Vec<_>, Vec<_>) = same
            .filter(|i| Some(*i) != snapshot.index)
            .partition(|i| Some(*i) < snapshot.index);
        let near = after.into_iter().chain(before.into_iter().rev());
        // On the way back from a commit prefer this file's edits to the branch diff.
        let mut here = place(file);
        if matches!(self.source, Source::Current) && snapshot.changes.current().is_none() {
            here.0 = Area::Working;
        }
        Follow {
            here: Some(here),
            near: near.map(|i| place(&files[i])).collect(),
            leaves: job.touches().is_some_and(|files| files.contains(file)),
            words,
            back: self.back,
        }
    }

    fn start(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(job, Job::Refresh) {
            self.history();
            match &self.source {
                Source::Since(_) => {
                    self.source = self.earlier.clone().map_or(Source::Current, Source::Since);
                }
                Source::Turn(old) if old.snapshots.is_err() => {
                    if let Some(now) = self.turns.iter().find(|t| t.number == old.number) {
                        self.source = Source::from_turn(now.clone());
                    }
                }
                _ => {}
            }
        } else if !matches!(self.source, Source::Current) {
            return;
        }
        self.rest(window, cx);
        self.reading = None;
        let place = self.place.clone();
        let follow = self.follow(&job, cx);
        self.back = false;
        let before = self
            .snapshot
            .as_ref()
            .and_then(|s| s.changes.current().cloned());
        let source = self.source.clone();
        let stop = Stop::default();
        self.notice = None;
        self.set_phase(
            match job {
                Job::Refresh => Phase::Reading,
                _ => Phase::Writing(stop.clone()),
            },
            cx,
        );
        let revision = self.revision;
        cx.spawn_in(window, async move |this, cx| {
            let (notice, snapshot, job) = cx
                .background_spawn(async move {
                    let notice = job.apply(&place, &stop);
                    let worked = matches!(notice, Some(Ok(_)));
                    let snapshot =
                        Snapshot::load(&place, &job, worked, before.as_deref(), &follow, &source);
                    (notice, snapshot, job)
                })
                .await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |review, cx| {
                    if review.revision != revision {
                        return;
                    }
                    if let Job::Commit(sent, _) = &job
                        && matches!(notice, Some(Ok(_)))
                        && &review.message.read(cx).value() == sent
                    {
                        review
                            .message
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    review.notice = notice;
                    match snapshot {
                        Ok(snapshot) => review.show(snapshot, cx),
                        Err(error) => {
                            review.notice = Some(Err(error));
                            review.clear_snapshot(cx);
                        }
                    }
                    // A hook or remote ends what it prints with the reason.
                    review.notice_scroll.scroll_to_bottom();
                    review.set_phase(Phase::Ready, cx);
                })
            });
        })
        .detach();
    }

    fn show(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        if let Some(branch) = snapshot.changes.branch()
            && let Workspace::Worktree(target) = &mut self.place
            && *branch != target.tree.branch
        {
            target.tree.branch.clone_from(branch);
            cx.emit(Renamed);
        }
        let old = self.snapshot.as_ref();
        let conflict = old.is_some_and(|old| {
            let known: Vec<_> = old.in_conflict().collect();
            snapshot.in_conflict().any(|file| !known.contains(&file))
        });
        let same_file = old.and_then(Snapshot::file).map(place) == snapshot.file().map(place);
        let same = same_file && old.is_some_and(|old| old.body == snapshot.body);
        if !same {
            let top = self.lines.logical_scroll_top();
            let rows = snapshot.body.rows(self.layout);
            self.lines
                .reset_with_uniform_height(rows, px(LINE * text_size::scale(cx)));
            // Somebody who reads on after a refresh stays about there.
            if same_file && top.item_ix < rows {
                self.lines.scroll_to(top);
            }
        }
        // What it compared is deleted with it, which can be thousands of files.
        let old = self.snapshot.replace(snapshot);
        cx.background_spawn(async move { drop(old) }).detach();
        self.settle_comments();
        self.arrange(cx);
        self.reveal();
        if conflict {
            // Nothing else can go on before that, and it is at the top.
            self.files.scroll_to_item(0, ScrollStrategy::Top);
        }
    }
}

#[cfg(test)]
mod tests;
