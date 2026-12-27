//! One review belongs to one checkout for its whole lifetime.
use crate::{
    chat::{Starts, starts},
    computer::Computer,
    text_size::{self, TextSize},
};
use globe_core::{
    git::{self, Area, Change, Changes, Lines, Preview, Stop, Target, Workspace},
    readable::visible,
};
use globe_engine::{engine::ThreadHandle, thread::LookBack};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use std::{collections::HashMap, path::Path, path::PathBuf, sync::Arc};

pub(crate) mod comments;
mod elsewhere;
mod files;
mod keyboard;
mod patch;
mod view;
use patch::Patch;

use files::Files;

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

pub(crate) enum Source {
    Here(Workspace),
    There(ThreadHandle, Entity<Computer>),
}

/// All that would be in a [`Quote`] now, after each change to it.
#[derive(Clone, Default)]
pub(crate) struct Commented {
    pub count: usize,
    pub text: String,
}
impl EventEmitter<Commented> for Review {}

pub(crate) struct Review {
    source: Source,
    /// Around the whole page. The list has the focus unless someone types.
    page: FocusHandle,
    focus: FocusHandle,
    message: Entity<TextareaState>,
    filter: Entity<InputState>,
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
    /// How the files were before the last message, or an earlier one, if the chat knows.
    pub earlier: Option<LookBack>,
    /// The page shows only what changed since then.
    recent: bool,
    /// The user comes back to this page, until its list is read again.
    back: bool,
}

enum Phase {
    Ready,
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
    files: Files,
    /// Something of all the work isn't merged, also where only a part is shown.
    unmerged: bool,
    /// The repository around the project, if that is only a folder in it. The list has
    /// all of it, because a commit takes all that is staged.
    around: Option<String>,
    /// The selected file, unless the filter leaves none to select.
    index: Option<usize>,
    body: Body,
}

/// What the right side shows of the selected file.
#[derive(PartialEq)]
enum Body {
    Reading,
    Patch(Patch),
    Partial(Patch),
    /// Why there are no lines to show.
    Note(String),
    Failed(String),
}

impl Body {
    /// Reads a change, and returns it as it is now with what there is to show.
    /// That is what Stage and Discard may touch.
    fn read(place: &Workspace, file: &Change) -> (Option<Change>, Self) {
        match git::diff(place, file) {
            Ok(Preview { change, patch }) => {
                let body = match patch {
                    Ok(text) => Self::Patch(Patch::new(&change.path, &text)),
                    Err(why) => Self::Note(why),
                };
                (Some(change), body)
            }
            Err(why) => (None, Self::Failed(why)),
        }
    }

    fn rows(&self) -> usize {
        match self {
            Self::Patch(patch) | Self::Partial(patch) => patch.rows.len(),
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
    matches_path(&file.path, words)
}

fn matches_path(path: &Path, words: &[String]) -> bool {
    let path = path.to_string_lossy().to_lowercase();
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
        earlier: Option<&LookBack>,
    ) -> Result<Self, String> {
        let mut changes = match (job.touches(), before) {
            (Some(files), Some(before)) => git::recheck(place, before, files)?,
            _ => git::changes(place)?,
        };
        let unmerged = changes.unmerged().next().is_some();
        if let (Workspace::Worktree(target), Some(then)) = (place, earlier) {
            changes.files = git::since(target, &then.kept, &then.stores, &Stop::default())?;
        }
        let known = |file: &Change| {
            let mut before = before.iter().flat_map(|before| &before.files);
            before.any(|old| old == file)
        };
        let news = |file: &Change| file.area == Area::Working && !known(file);
        let news = follow.back.then(|| changes.files.iter().position(news));
        let index = news.flatten();
        let index = index.or_else(|| follow.find(&changes.files, follow.leaves && worked));
        let selected = index.and_then(|index| changes.files.get_mut(index));
        let body = match selected {
            Some(file) => {
                let (now, body) = Body::read(place, file);
                *file = now.unwrap_or_else(|| file.clone());
                body
            }
            None => Body::Patch(Patch::default()),
        };
        #[expect(clippy::disallowed_methods, reason = "it runs in the background")]
        let around = match place {
            Workspace::Project(path) => git::checkout_root(path).filter(|root| root != path),
            Workspace::Worktree(_) => None,
        };
        let around = around.and_then(|root| Some(root.file_name()?.to_string_lossy().into()));
        Ok(Self {
            around,
            unmerged,
            files: Files::Here(Arc::new(changes)),
            index,
            body,
        })
    }

    /// The change on screen, if it is one of this computer.
    fn file(&self) -> Option<&Change> {
        self.files.local()?.files.get(self.index?)
    }

    fn in_conflict(&self) -> impl Iterator<Item = &Path> {
        let files = self
            .files
            .local()
            .into_iter()
            .flat_map(|changes| &changes.files);
        files
            .filter(|file| Part::of(file) == Part::Conflict)
            .map(|file| &*file.path)
    }
}

/// The lines that all of these add and remove.
fn total<'a>(files: impl IntoIterator<Item = files::File<'a>>) -> Lines {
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
                let pushed = git::push(copy(place)?, changes, stop);
                pushed.map(|_| "Pushed branch to origin.".into())
            }
        })
    }

    /// Whether it has Git run a file that is new there.
    fn starts_files(&self, place: &Workspace) -> bool {
        let there = |changes, there| !started(changes, there).is_empty();
        match self {
            Self::Commit(_, changes) if copy(place).is_none() => there(changes, Starts::Here),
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
                (
                    "Push",
                    format!(
                        "{}{}{}{}Push {branch} at {} to origin/{branch}?",
                        started(changes, Starts::Copy),
                        workflows(changes),
                        secrets(changes),
                        marked(changes, Area::Committed),
                        &changes.head[..8]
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
        Workspace::Project(_) => None,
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
    pub fn new(source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        if let Source::There(_, computer) = &source {
            cx.observe_in(computer, window, |review, _, window, cx| {
                review.follow_computer(window, cx);
            })
            .detach();
        }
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
        cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filtered(cx);
            }
        })
        .detach();
        let mut review = Self {
            source,
            page: cx.focus_handle(),
            focus: cx.focus_handle().tab_stop(true),
            message,
            filter,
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
            earlier: None,
            recent: false,
            back: false,
        };
        cx.observe_global::<TextSize>(|review, _| review.lines.remeasure())
            .detach();
        review.start(Job::Refresh, window, cx);
        review
    }

    /// Shows the page again, with the message and the place that were left. What is new
    /// since then comes first.
    pub fn reopen(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        self.source = source;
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

    /// Shows only what changed since the last message, or everything.
    fn look_at(&mut self, recent: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.recent != recent {
            self.keep_comment(cx);
            self.recent = recent;
            self.start(Job::Refresh, window, cx);
        }
    }

    /// The comment that is being written, or the list. There, letters stage and commit.
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        let file = self.snapshot.as_ref().and_then(Snapshot::file);
        let writing = self.comments.field().filter(|_| {
            let changes = self.snapshot.iter().filter_map(|s| s.files.local());
            let files = changes.flat_map(|changes| &changes.files);
            self.comments.in_view(file, files)
        });
        writing.map_or_else(|| self.focus.clone(), |field| field.focus_handle(cx))
    }

    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Writing(_))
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
        for (index, file) in snapshot.files.iter().enumerate() {
            let (of, shown) = (file.part, matches_path(file.path, &words));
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
        if !self.takes_jobs() {
            return;
        }
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        if snapshot.index == Some(index) {
            return;
        }
        let Source::Here(place) = &self.source else {
            self.select_elsewhere(index, cx);
            return;
        };
        let Some(file) = snapshot
            .files
            .local()
            .and_then(|changes| changes.files.get(index))
            .cloned()
        else {
            return;
        };
        let place = place.clone();
        snapshot.index = Some(index);
        snapshot.body = Body::Reading;
        // Its field goes with the line, and the words stay.
        self.keep_comment(cx);
        self.lines.reset(0);
        self.revision += 1;
        self.reveal();
        self.reading = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_spawn(async move { Body::read(&place, &file) });
            let (now, body) = read.await;
            let _ = this.update(cx, |review, cx| {
                review.reading = None;
                review.revision += 1;
                if let Some(snapshot) = &mut review.snapshot {
                    if let Some(now) = now
                        && let Files::Here(changes) = &mut snapshot.files
                    {
                        Arc::make_mut(changes).files[index] = now;
                    }
                    let line = px(LINE * text_size::scale(cx));
                    review.lines.reset_with_uniform_height(body.rows(), line);
                    snapshot.body = body;
                }
                review.settle_comments();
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
        let files = &snapshot.files.local().expect("selected local file").files;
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
        Follow {
            here: Some(place(file)),
            near: near.map(|i| place(&files[i])).collect(),
            leaves: job.touches().is_some_and(|files| files.contains(file)),
            words,
            back: self.back,
        }
    }

    fn start(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        self.rest(window, cx);
        self.reading = None;
        let Source::Here(place) = &self.source else {
            if matches!(job, Job::Refresh) {
                self.refresh_elsewhere(window, cx);
            }
            return;
        };
        let place = place.clone();
        let follow = self.follow(&job, cx);
        self.back = false;
        let before = self
            .snapshot
            .as_ref()
            .and_then(|s| s.files.local().cloned());
        self.recent &= self.earlier.is_some();
        let earlier = self.earlier.clone().filter(|_| self.recent);
        let stop = Stop::default();
        self.notice = None;
        self.set_phase(
            match job {
                Job::Refresh => Phase::Reading,
                _ => Phase::Writing(stop.clone()),
            },
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let (notice, snapshot, job) = cx
                .background_spawn(async move {
                    let notice = job.apply(&place, &stop);
                    let worked = matches!(notice, Some(Ok(_)));
                    let snapshot = Snapshot::load(
                        &place,
                        &job,
                        worked,
                        before.as_deref(),
                        &follow,
                        earlier.as_ref(),
                    );
                    (notice, snapshot, job)
                })
                .await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |review, cx| {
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
                            review.snapshot = None;
                            review.rows.clear();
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
        if let Source::Here(Workspace::Worktree(target)) = &mut self.source
            && let Some(branch) = snapshot
                .files
                .local()
                .and_then(|changes| changes.branch.as_ref())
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
        let selection = |snapshot: &Snapshot| {
            let file = snapshot.files.at(snapshot.index?)?;
            Some((file.part, file.path.to_path_buf()))
        };
        let same_file = old.and_then(selection) == selection(&snapshot);
        let same = same_file && old.is_some_and(|old| old.body == snapshot.body);
        if !same {
            let top = self.lines.logical_scroll_top();
            self.lines
                .reset_with_uniform_height(snapshot.body.rows(), px(LINE * text_size::scale(cx)));
            // Somebody who reads on after a refresh stays about there.
            if same_file && top.item_ix < snapshot.body.rows() {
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
