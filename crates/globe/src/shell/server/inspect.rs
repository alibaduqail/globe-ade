//! The server supplies all work records and diffs. Nothing in this view
//! resolves paths on disk, follows a URL, or executes a command.
use super::Server;
use crate::{
    diff_find::{Event, Finder, Index, Marks},
    press::Press,
    readable::{self, Side},
    split_diff::{Kind, Mode, Row as Pair, Split, Unified},
    ui::{self, button},
};
use globe_core::readable::visible;
use gpui::{prelude::*, *};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use t3_client::{Command, DiffRequest, History, RepositoryDiff, TurnDiff};

const LINE_HEIGHT: f32 = 20.;

#[derive(Default)]
pub(super) enum Panel {
    #[default]
    Conversation,
    Terminal,
    Activity(Option<(String, String)>),
    Files(super::files::Browser),
    Changes(DiffRequest, Loaded),
}

pub(super) enum Loaded {
    Waiting,
    Failed(t3_client::Error),
    Ready(Changes),
}

pub(crate) struct Changes {
    patch: Arc<Patch>,
    scroll: UniformListScrollHandle,
    finder: Option<Entity<Finder>>,
}

impl Loaded {
    pub(super) fn finder(&self) -> Option<&Entity<Finder>> {
        match self {
            Self::Ready(view) => view.finder.as_ref(),
            _ => None,
        }
    }
}

/// The line index refers into the same strings that Copy uses. Build it away
/// from the UI thread and shape just the rows visible in the window.
pub(crate) struct Patch {
    diff: String,
    repositories: Vec<RepositoryDiff>,
    lines: Vec<Line>,
    split: Split,
}

enum Line {
    Heading(usize),
    Text(usize, Range<usize>, Kind),
    Limit,
}

impl Line {
    fn kind(&self) -> Kind {
        match self {
            Self::Heading(_) | Self::Limit => Kind::Header,
            Self::Text(_, _, kind) => *kind,
        }
    }
}

impl Patch {
    pub(crate) fn new(diff: String, repositories: Vec<RepositoryDiff>) -> Self {
        let mut lines = Vec::new();
        'repositories: for (i, text) in std::iter::once(&diff)
            .chain(repositories.iter().map(|r| &r.diff))
            .enumerate()
        {
            if text.is_empty() {
                continue;
            }
            if i > 0 {
                lines.push(Line::Heading(i));
            }
            let mut parser = Unified::default();
            let mut start = 0;
            for line in text.split_inclusive('\n') {
                if lines.len() >= 100_000 {
                    lines.push(Line::Limit);
                    break 'repositories;
                }
                let raw = line.trim_end_matches(['\n', '\r']);
                lines.push(Line::Text(
                    i,
                    start..start + raw.len(),
                    parser.classify(raw),
                ));
                start += line.len();
            }
        }
        let split = Split::new(lines.iter().map(Line::kind));
        Self {
            diff,
            repositories,
            lines,
            split,
        }
    }

    pub(crate) fn copy(&self) -> String {
        use std::fmt::Write as _;
        let mut text = self.diff.clone();
        for repo in &self.repositories {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            let _ = writeln!(text, "# {}", visible(&repo.name));
            text.push_str(&repo.diff);
        }
        text
    }

    pub(crate) fn diff_line(&self, index: usize) -> Option<&str> {
        match self.lines.get(index)? {
            Line::Text(0, range, _) => self.diff.get(range.clone()),
            _ => None,
        }
    }

    fn shown(&self, i: usize) -> (String, bool) {
        let text = match &self.lines[i] {
            Line::Heading(index) => self.repositories[*index - 1].name.as_str(),
            Line::Limit => "Showing the first 100,000 lines. Copy to read the rest.",
            Line::Text(index, range, _) => {
                let source = if *index == 0 {
                    &self.diff
                } else {
                    &self.repositories[*index - 1].diff
                };
                &source[range.clone()]
            }
        };
        let end = text.floor_char_boundary(4096);
        (visible(&text[..end]).into_owned(), end < text.len())
    }

    fn index(&self, stop: &AtomicBool) -> Index {
        let mut index = Index::default();
        for (i, line) in self.lines.iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if matches!(line, Line::Limit) {
                index.partial();
                break;
            }
            let (text, cut) = self.shown(i);
            if cut {
                index.partial();
            }
            if !index.push(0, i, &text) {
                break;
            }
        }
        index
    }

    fn row(&self, mode: Mode, i: usize, marks: &Marks, cx: &App) -> Div {
        let line = |i| self.line(i, marks, false, cx);
        if mode == Mode::Unified {
            return line(i);
        }
        match self.split.row(i).expect("row within split list") {
            Pair::Header(index) => line(index),
            Pair::Context(index) => self.line(index, marks, true, cx),
            Pair::Change { before, after } => columns(before.map(line), after.map(line)),
        }
    }

    fn line(&self, i: usize, marks: &Marks, both: bool, cx: &App) -> Div {
        let (mut text, _) = self.shown(i);
        let side = match self.lines[i].kind() {
            Kind::Removed => Side::Removed,
            Kind::Added => Side::Added,
            _ => Side::Same,
        };
        let color = match &self.lines[i] {
            Line::Heading(_) => ui::STRONG,
            Line::Limit => ui::WARNING,
            Line::Text(_, _, Kind::Header) if text.starts_with("@@") => ui::WARNING,
            Line::Text(_, _, Kind::Header)
                if text.starts_with("diff --git ")
                    || text.starts_with("--- ")
                    || text.starts_with("+++ ") =>
            {
                ui::STRONG
            }
            _ => side.ink(),
        };
        let mut found = marks.row(0, i, &text, 0);
        // Shrink the text around the current match before the match itself.
        let active = found.iter().position(|(_, here)| *here).map(|at| {
            let range = found[at].0.clone();
            let suffix = SharedString::from(text.split_off(range.end));
            let current = SharedString::from(text.split_off(range.start));
            let mut after = found.split_off(at + 1);
            found.truncate(at);
            for (r, _) in &mut after {
                *r = r.start - range.end..r.end - range.end;
            }
            (current, suffix, after)
        });
        let text = SharedString::from(text);
        let cell = |mirror: bool| {
            let row = div()
                .when(!mirror, |row| {
                    row.debug_selector(|| format!("remote-diff-line-{i}"))
                })
                .h(ui::pt(LINE_HEIGHT))
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .px(px(12.))
                .text_size(ui::pt(12.))
                .font_family(ui::code(cx))
                .bg(side.ground())
                .text_color(color);
            let prefix = readable::marked(text.clone(), &found);
            let Some((current, suffix, after)) = &active else {
                return row.truncate().child(prefix);
            };
            row.flex()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(side == Side::Same, |d| d.text_ellipsis_start())
                        .child(prefix),
                )
                .child(
                    div()
                        .when(!mirror, |d| d.debug_selector(|| "remote-diff-match".into()))
                        .flex_shrink_0()
                        .max_w_full()
                        .truncate()
                        .bg(readable::found_ground(true))
                        .text_color(ui::STRONG)
                        .child(current.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(readable::marked(suffix.clone(), after)),
                )
        };
        if both {
            columns(Some(cell(true)), Some(cell(false)))
        } else {
            cell(false)
        }
    }
}

fn columns(before: Option<Div>, after: Option<Div>) -> Div {
    let column = |cell| div().flex_1().min_w_0().overflow_hidden().children(cell);
    div()
        .flex()
        .flex_shrink_0()
        .h(ui::pt(LINE_HEIGHT))
        .w_full()
        .child(column(before))
        .child(div().flex_shrink_0().w(px(1.)).bg(ui::BORDER))
        .child(column(after))
}

impl Changes {
    pub(crate) fn new(patch: Arc<Patch>) -> Self {
        Self {
            patch,
            scroll: UniformListScrollHandle::new(),
            finder: None,
        }
    }

    pub(crate) fn lines(&self, mode: Mode, cx: &App) -> Div {
        self.lines_with(mode, cx, |_, row| row)
    }

    pub(crate) fn lines_with(
        &self,
        mode: Mode,
        cx: &App,
        decorate: impl Fn(usize, Div) -> Div + 'static,
    ) -> Div {
        let patch = self.patch.clone();
        let marks = self
            .finder
            .as_ref()
            .map(|f| f.read(cx).marks())
            .unwrap_or_default();
        let list = uniform_list(
            "remote-patch",
            patch.split.count(mode),
            move |range, _, cx| {
                range
                    .map(|i| decorate(i, patch.row(mode, i, &marks, cx)))
                    .collect()
            },
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(mode == Mode::Split, |body| {
                let title = |id: &'static str, label: &'static str| {
                    Some(
                        div()
                            .debug_selector(|| id.into())
                            .w_full()
                            .px(px(12.))
                            .truncate()
                            .child(label),
                    )
                };
                body.child(
                    columns(
                        title("remote-diff-before", "Before"),
                        title("remote-diff-after", "After"),
                    )
                    .text_size(ui::pt(12.))
                    .text_color(ui::MUTED)
                    .border_b_1()
                    .border_color(ui::BORDER),
                )
            })
            .child(list)
    }
}

fn info(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .size_full()
        .items_center()
        .justify_center()
        .text_color(ui::MUTED)
        .text_size(px(13.))
        .p(px(16.))
        .child(text.into())
}

impl Server {
    pub(super) fn find_chat(&self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.panel, Panel::Conversation) && self.detail.is_some() {
            self.transcript.update(cx, |view, cx| view.find(window, cx));
        }
    }

    pub(super) fn clear_diff_find(&mut self) {
        if let Panel::Changes(_, Loaded::Ready(view)) = &mut self.panel {
            view.finder = None;
        }
    }

    fn switch_diff_layout(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Panel::Changes(_, Loaded::Ready(view)) = &self.panel else {
            return;
        };
        let split = &view.patch.split;
        let current = view
            .finder
            .as_ref()
            .and_then(|finder| finder.read(cx).marks().current().map(|hit| hit.row));
        let (anchor, strategy) = if let Some(row) = current {
            (Some(row), ScrollStrategy::Center)
        } else {
            let offset = -view.scroll.0.borrow().base_handle.offset().y;
            let height = ui::pt(LINE_HEIGHT).to_pixels(window.rem_size());
            let top = (offset / height) as usize;
            (split.original(self.diff_mode, top), ScrollStrategy::Top)
        };
        self.diff_mode = self.diff_mode.next();
        if let Some(row) = anchor.and_then(|index| split.display(self.diff_mode, index)) {
            view.scroll.scroll_to_item_strict(row, strategy);
        }
        cx.notify();
    }

    pub(super) fn find_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Panel::Changes(_, Loaded::Ready(view)) = &mut self.panel else {
            return;
        };
        if view.patch.lines.is_empty() {
            return;
        }
        if let Some(finder) = &view.finder {
            finder.update(cx, |f, cx| f.focus(window, cx));
            return;
        }
        let patch = view.patch.clone();
        let finder = Finder::open(window, cx, move |stop| patch.index(stop));
        cx.subscribe_in(&finder, window, |s, finder, event, w, cx| {
            let Panel::Changes(_, Loaded::Ready(view)) = &mut s.panel else {
                return;
            };
            if view.finder.as_ref() != Some(finder) {
                return;
            }
            match event {
                Event::Close => {
                    view.finder = None;
                    s.diff_focus.focus(w, cx);
                }
                Event::Changed(Some(hit)) => {
                    if let Some(row) = view.patch.split.display(s.diff_mode, hit.row) {
                        view.scroll.scroll_to_item(row, ScrollStrategy::Center);
                    }
                }
                Event::Changed(None) => {}
            }
            cx.notify();
        })
        .detach();
        view.finder = Some(finder);
        cx.notify();
    }

    pub(super) fn review_changed(&self, next: &t3_client::Thread) -> bool {
        let (Panel::Changes(request, _), Some(previous)) = (&self.panel, &self.detail) else {
            return false;
        };
        // A repository's baseline can be older than the previous turn.
        // Later checkpoints do not affect a review already in progress.
        let relevant = |cp: &&Arc<t3_client::Checkpoint>| {
            !cp.conversation_only
                && cp
                    .app_run_ordinal
                    .is_some_and(|n| n <= request.to_turn_count)
        };
        !previous
            .checkpoints
            .iter()
            .filter(relevant)
            .eq(next.checkpoints.iter().filter(relevant))
    }

    pub(super) fn receive_diff(
        &mut self,
        request: DiffRequest,
        result: Result<Arc<TurnDiff>, t3_client::Error>,
        cx: &mut Context<Self>,
    ) {
        let Panel::Changes(current, loaded) = &mut self.panel else {
            return;
        };
        if current != &request || !matches!(loaded, Loaded::Waiting) {
            return;
        }
        match result {
            Err(error) => *loaded = Loaded::Failed(error),
            Ok(body) => {
                let task = cx.background_executor().spawn(async move {
                    let body = Arc::unwrap_or_clone(body);
                    Arc::new(Patch::new(body.diff, body.repositories))
                });
                cx.spawn(async move |this, cx| {
                    let patch = task.await;
                    let _ = this.update(cx, |this, cx| {
                        if let Panel::Changes(current, loaded) = &mut this.panel
                            && *current == request
                            && matches!(loaded, Loaded::Waiting)
                        {
                            *loaded = Loaded::Ready(Changes::new(patch));
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn inspect_changes(
        &mut self,
        to: u64,
        all: bool,
        ignore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = &self.detail else {
            return;
        };
        let request = DiffRequest {
            request_id: uuid::Uuid::new_v4(),
            thread_id: thread.id.clone(),
            from_turn_count: if all { 0 } else { to.saturating_sub(1) },
            to_turn_count: to,
            ignore_whitespace: ignore,
        };
        if self.send(Command::Diff(request.clone())) {
            self.detach_terminal();
            self.panel = Panel::Changes(request, Loaded::Waiting);
            self.diff_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn inspection_tabs(&self, cx: &Context<Self>) -> Div {
        let Some(thread) = &self.detail else {
            return div();
        };
        let latest = thread.reviewable_turns().last().copied();
        div()
            .w_full()
            .px(px(18.))
            .pb(px(5.))
            .gap(px(5.))
            .flex()
            .flex_wrap()
            .items_center()
            .child(
                button("remote-conversation", "Chat")
                    .quiet()
                    .small()
                    .selected(matches!(self.panel, Panel::Conversation))
                    .acts_on(thread.id.clone())
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.detach_terminal();
                        s.panel = Panel::Conversation;
                        cx.notify();
                    })),
            )
            .child(
                button(
                    "remote-activity",
                    format!("Activity · {}", thread.activity.len()),
                )
                .small()
                .quiet()
                .selected(matches!(self.panel, Panel::Activity(_)))
                .acts_on(thread.id.clone())
                .on_click(cx.listener(|s, _, _, cx| {
                    s.detach_terminal();
                    s.panel = Panel::Activity(None);
                    cx.notify();
                })),
            )
            .when(matches!(self.panel, Panel::Conversation), |bar| {
                bar.child(
                    button("remote-find-chat", "Find")
                        .small()
                        .quiet()
                        .name("Find in conversation")
                        .acts_on(thread.id.clone())
                        .on_click(cx.listener(|s, _, w, cx| s.find_chat(w, cx))),
                )
            })
            .when(
                thread.history != History::Complete
                    && matches!(self.panel, Panel::Conversation | Panel::Activity(_)),
                |bar| {
                    let button = match thread.history {
                        History::Loading => {
                            button("remote-earlier", "Loading…").off("Reading earlier messages")
                        }
                        History::Failed(error) => {
                            button("remote-earlier", "Retry history").tip(error.to_string())
                        }
                        _ => button("remote-earlier", "Load earlier"),
                    };
                    bar.child(
                        button
                            .small()
                            .quiet()
                            .when(self.link.is_none(), |b| b.off("Reconnect to read history"))
                            .acts_on(thread.id.clone())
                            .on_click(cx.listener(|s, id: &String, _, cx| {
                                if !s.background
                                    && !s.reconnecting
                                    && !s.choosing_server
                                    && s.detail.as_ref().is_some_and(|t| {
                                        t.id == *id
                                            && matches!(
                                                t.history,
                                                History::Available | History::Failed(_)
                                            )
                                    })
                                    && s.send(Command::LoadEarlier(id.clone()))
                                    && let Some(thread) = &mut s.detail
                                {
                                    thread.history = History::Loading;
                                }
                                cx.notify();
                            })),
                    )
                },
            )
            .when(
                self.config.as_ref().is_some_and(|c| c.can_read_files),
                |bar| {
                    bar.child(
                        button("remote-files", "Files")
                            .small()
                            .quiet()
                            .selected(matches!(self.panel, Panel::Files(_)))
                            .when(self.link.is_none(), |b| b.off("Reconnect to read files"))
                            .acts_on(thread.id.clone())
                            .on_click(cx.listener(|s, _, window, cx| s.browse(window, cx))),
                    )
                },
            )
            .when(self.git_available(), |bar| {
                bar.child(
                    button("remote-git", "Git")
                        .small()
                        .quiet()
                        .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                        .acts_on(thread.id.clone())
                        .on_click(cx.listener(|s, _, w, cx| s.open_git(w, cx))),
                )
            })
            .when(
                self.config.as_ref().is_some_and(|c| c.can_use_terminal),
                |bar| {
                    bar.child(
                        button("remote-terminal", "Terminal")
                            .small()
                            .quiet()
                            .selected(matches!(self.panel, Panel::Terminal))
                            .acts_on(thread.id.clone())
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.panel = Panel::Terminal;
                                cx.notify();
                            })),
                    )
                },
            )
            .child(
                button("remote-changes", "Changes")
                    .small()
                    .quiet()
                    .selected(matches!(self.panel, Panel::Changes(..)))
                    .when(latest.is_none(), |b| b.off("No Git checkpoints available"))
                    .when(self.link.is_none(), |b| b.off("Reconnect to read changes"))
                    .acts_on((thread.id.clone(), latest.map(|n| n.to_string())))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(turn) = latest {
                            s.inspect_changes(turn, false, false, w, cx);
                        }
                    })),
            )
    }

    pub(super) fn inspected(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(error) = self.detail_error
            && let Some(super::Target::Thread(id)) = &self.selected
        {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .text_color(ui::MUTED)
                .child(error.to_string())
                .when(self.link.is_some(), |body| {
                    body.child(
                        button("reload-thread", "Reload thread")
                            .acts_on(id.clone())
                            .on_click(cx.listener(|s, id: &String, _, cx| {
                                if s.send(Command::Open(id.clone())) {
                                    s.detail_error = None;
                                }
                                cx.notify();
                            })),
                    )
                })
                .into_any_element();
        }
        let Some(thread) = &self.detail else {
            return info("Loading thread…").into_any_element();
        };
        match &self.panel {
            Panel::Conversation => self.transcript.clone().into_any_element(),
            Panel::Terminal => self.terminal_panel(&thread.id, cx).into_any_element(),
            Panel::Files(files) => files.view(self.can_edit_files(), cx).into_any_element(),
            Panel::Activity(id) => {
                if thread.activity.is_empty() {
                    return info("No tool activity in this thread.").into_any_element();
                }
                let server = cx.entity();
                let list =
                    uniform_list("remote-work", thread.activity.len(), move |range, _, cx| {
                        let view = server.read(cx);
                        let selected = match &view.panel {
                            Panel::Activity(id) => id.as_ref(),
                            _ => None,
                        };
                        let weak = server.downgrade();
                        range
                            .filter_map(|i| {
                                let activity = &view.detail.as_ref()?.activity;
                                let item = activity.get(activity.len().checked_sub(i + 1)?)?;
                                let key = item.key();
                                let weak = weak.clone();
                                let status = match item.status.as_str() {
                                    _ if item.failed() => ui::DANGER,
                                    "completed" => ui::GOOD,
                                    "failed" | "error" => ui::DANGER,
                                    "running" | "pending" => ui::WARNING,
                                    _ => ui::FAINT,
                                };
                                Some(
                                    div()
                                        .id(("work-record", i))
                                        .debug_selector(move || format!("work-record-{i}"))
                                        .role(Role::Button)
                                        .aria_label(item.label.clone())
                                        .h(px(34.))
                                        .w_full()
                                        .flex()
                                        .gap(px(10.))
                                        .px(px(10.))
                                        .items_center()
                                        .cursor_pointer()
                                        .rounded(px(6.))
                                        .text_size(px(13.))
                                        .when(selected == Some(&key), |row| {
                                            row.bg(ui::SIDE_SELECTED)
                                        })
                                        .hover(|row| row.bg(ui::HOVER))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .truncate()
                                                .child(visible(&item.label).into_owned()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(status)
                                                .child(visible(&item.status).into_owned()),
                                        )
                                        .acts_on(key)
                                        .on_click(move |id, _, cx| {
                                            let _ = weak.update(cx, |s, cx| {
                                                if let Panel::Activity(selected) = &mut s.panel {
                                                    *selected = (selected.as_ref() != Some(id))
                                                        .then(|| id.clone());
                                                    cx.notify();
                                                }
                                            });
                                        }),
                                )
                            })
                            .collect()
                    })
                    .w_full()
                    .flex_1()
                    .min_h_0();
                let entry = id.as_ref().and_then(|(source, id)| {
                    thread
                        .activity
                        .iter()
                        .find(|a| a.thread_id == *source && a.id == *id)
                });
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .px(px(16.))
                    .gap(px(8.))
                    .child(list)
                    .when_some(entry, |root, item| {
                        let text = item.details();
                        let value = text.to_owned();
                        root.child(
                            div()
                                .id(SharedString::from(format!("remote-output-{}", item.id)))
                                .max_h(relative(0.55))
                                .overflow_y_scroll()
                                .bg(ui::RAISED)
                                .rounded(px(10.))
                                .p(px(12.))
                                .text_size(px(12.))
                                .child(
                                    button("remote-copy-output", "Copy details")
                                        .quiet()
                                        .small()
                                        .acts_on(item.key())
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                value.clone(),
                                            ))
                                        }),
                                )
                                .child(
                                    div()
                                        .font_family(ui::code(cx))
                                        .whitespace_normal()
                                        .child(visible(text).into_owned()),
                                ),
                        )
                    })
                    .into_any_element()
            }
            Panel::Changes(request, loaded) => {
                let turns = thread.reviewable_turns();
                let end = request.to_turn_count;
                let all = request.from_turn_count == 0 && end > 1;
                let ignore = request.ignore_whitespace;
                let previous = turns.range(..end).next_back().copied();
                let next = turns.range(end.saturating_add(1)..).next().copied();
                let mut tools = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(5.))
                    .px(px(8.));
                for (id, label, turn) in [
                    ("remote-previous", "Earlier", previous),
                    ("remote-next", "Later", next),
                ] {
                    tools = tools.child(
                        button(id, label)
                            .quiet()
                            .small()
                            .when(turn.is_none(), |b| b.off("No other checkpoint"))
                            .acts_on((thread.id.clone(), turn.map(|n| n.to_string())))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Some(n) = turn {
                                    s.inspect_changes(n, all, ignore, w, cx);
                                }
                            })),
                    );
                }
                tools = tools
                    .child(
                        div()
                            .text_color(ui::MUTED)
                            .text_size(px(12.))
                            .child(format!("Turn {end}")),
                    )
                    .when(end > 1, |row| {
                        row.child(
                            button("remote-all", "From start")
                                .quiet()
                                .small()
                                .selected(all)
                                .acts_on((thread.id.clone(), format!("{end}:{all}")))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.inspect_changes(end, !all, ignore, w, cx)
                                })),
                        )
                    })
                    .child(
                        button("remote-ignore-space", "Ignore whitespace")
                            .quiet()
                            .small()
                            .selected(ignore)
                            .acts_on((thread.id.clone(), format!("{end}:{ignore}")))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.inspect_changes(end, all, !ignore, w, cx)
                            })),
                    );
                let content = match loaded {
                    Loaded::Waiting => info("Loading checkpoint…").into_any_element(),
                    Loaded::Failed(error) => info(error.to_string()).into_any_element(),
                    Loaded::Ready(view) if view.patch.lines.is_empty() => {
                        info("No changes in this range.").into_any_element()
                    }
                    Loaded::Ready(view) => {
                        let copy = view.patch.clone();
                        let revision = request.request_id.to_string();
                        let mode = self.diff_mode;
                        tools = tools
                            .child(
                                button("remote-find-diff", "Find")
                                    .quiet()
                                    .small()
                                    .name("Find in diff")
                                    .acts_on(revision.clone())
                                    .on_click(cx.listener(|s, _, w, cx| s.find_diff(w, cx))),
                            )
                            .child(
                                button("remote-diff-layout", mode.label())
                                    .quiet()
                                    .small()
                                    .name(format!("{} diff layout", mode.label()))
                                    .tip(mode.tip())
                                    .acts_on((revision.clone(), mode))
                                    .on_click(
                                        cx.listener(|s, _, w, cx| s.switch_diff_layout(w, cx)),
                                    ),
                            )
                            .child(
                                button("copy-remote-patch", "Copy diff")
                                    .quiet()
                                    .small()
                                    .acts_on(revision)
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy.copy(),
                                        ))
                                    }),
                            );
                        view.lines(mode, cx).into_any_element()
                    }
                };
                div()
                    .track_focus(&self.diff_focus)
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(10.))
                    .child(tools)
                    .children(loaded.finder().cloned())
                    .child(
                        div()
                            .debug_selector(|| "remote-diff-lines".into())
                            .flex_1()
                            .min_h_0()
                            .child(content),
                    )
                    .into_any_element()
            }
        }
    }
}
