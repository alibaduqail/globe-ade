//! A saved comparison belongs to one reply in one chat. Only its graph follows
//! the files on disk. The list and its patches stay at the two saved trees.
use super::{Chat, Page, tools::Opening};
use crate::{
    files::preview::open_relative,
    graph::{Graph, OpenFile},
    index::map_path_allowed,
    press::Serial,
    review::patch::Patch,
    search::{self, Key},
    text_size,
};
use globe_core::{
    git::{self, Change, Stop, Workspace},
    readable::visible,
};
use globe_engine::thread::{Thread, TurnComparison as TurnChanges};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState};
use std::path::{Path, PathBuf};

mod view;

/// Its entity id changes when either saved tree, the copy or the turn changes.
#[derive(PartialEq, Eq)]
pub(super) struct Reply {
    turn: usize,
    root: PathBuf,
    pair: Result<TurnChanges, String>,
}

impl Reply {
    pub(super) fn latest(thread: &Thread) -> Option<Self> {
        if thread.busy() {
            return None;
        }
        let turn = thread.last_completed_turn()?;
        Some(Self {
            turn,
            root: thread.working_directory(),
            pair: thread.changes_for(turn),
        })
    }
}

struct File {
    /// The graph and Files use project paths. Git still needs the repository paths.
    path: PathBuf,
    label: SharedString,
    key: Key,
    change: Change,
}

fn name(path: &Path) -> String {
    match path.to_str() {
        Some(name) => visible(name).replace('\n', "\\n").replace('\t', "\\t"),
        None => format!("{path:?}"),
    }
}

impl File {
    fn in_project(change: Change, subdir: &Path) -> Option<Self> {
        let relative = |path: &Path| {
            let path = path.strip_prefix(subdir).ok()?;
            map_path_allowed(path).then(|| path.to_owned())
        };
        let path = relative(&change.path)?;
        let label = match &change.from {
            Some(from) => format!("{} → {}", name(&relative(from)?), name(&path)),
            None => name(&path),
        };
        Some(Self {
            path,
            key: Key::new(&label),
            label: label.into(),
            change,
        })
    }

    fn kind(&self) -> &'static str {
        match self.change.kind {
            'A' | '?' => "Added",
            'D' => "Deleted",
            'R' => "Renamed",
            _ => "Edited",
        }
    }
}

struct Saved {
    files: Vec<File>,
    omitted: usize,
    paths: Vec<PathBuf>,
}

fn compare(pair: TurnChanges, stop: &Stop) -> Result<Saved, String> {
    let TurnChanges {
        target,
        stores,
        before,
        after,
        ..
    } = pair;
    let (changes, hidden) = git::during_turn(&target, &before, &after, &stores, stop)?;
    let total = changes.len() + hidden;
    let mut files: Vec<_> = changes
        .into_iter()
        .filter_map(|change| File::in_project(change, &target.tree.subdir))
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let omitted = total - files.len();
    let paths = files.iter().map(|file| file.path.clone()).collect();
    Ok(Saved {
        files,
        omitted,
        paths,
    })
}

enum Screen {
    Loading,
    Unavailable(String),
    Map,
    File {
        path: PathBuf,
        label: SharedString,
        body: Body,
        error: Option<String>,
    },
}

enum Body {
    Reading,
    Neighbor,
    Patch(Patch),
    Note(String),
}

impl Body {
    fn read(target: &git::Target, change: &Change) -> Self {
        match git::diff(target, change).and_then(|preview| preview.patch) {
            Ok(text) => {
                let patch = Patch::new(&change.path, &text);
                if patch.rows.is_empty() {
                    Self::Note("No text changed.".into())
                } else {
                    Self::Patch(patch)
                }
            }
            Err(why) => Self::Note(why),
        }
    }
}

/// The graph is new on every opening. The revision distinguishes visits to the
/// same file even if a previous request is still running.
type Visit = (EntityId, Serial);

pub(super) struct TurnMap {
    pub(super) focus: FocusHandle,
    reply: Entity<Reply>,
    pub(super) graph: Entity<Graph>,
    revision: usize,
    screen: Screen,
    pending: Option<Task<()>>,
    stop: Stop,
    files: Vec<File>,
    omitted: usize,
    filter: Entity<InputState>,
    rows: Vec<usize>,
    cursor: usize,
    scroll: UniformListScrollHandle,
    pub(super) lines: ListState,
}

impl Drop for TurnMap {
    fn drop(&mut self) {
        self.stop.now();
    }
}

impl Chat {
    pub(super) fn refresh_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = &mut self.shown else { return };
        let latest = self.thread.read(Reply::latest);
        let previous = shown.map_reply.as_ref().map(|reply| reply.read(cx));
        if previous == latest.as_ref() {
            return;
        }
        // The final capture can arrive while the user is looking at its absence.
        let captured = previous.zip(latest.as_ref()).is_some_and(|(old, new)| {
            old.turn == new.turn && old.root == new.root && old.pair.is_err() && new.pair.is_ok()
        });
        shown.map_reply = latest.map(|reply| cx.new(|_| reply));
        let id = shown.map_reply.as_ref().map(Entity::entity_id);
        if let Page::TurnMap(map) = &self.page {
            let reopen = captured && map.focus.contains_focused(window, cx);
            self.close_turn_map(window, cx);
            if reopen && let Some(id) = id {
                self.show_turn_map(&id, window, cx);
            }
        }
        cx.notify();
    }

    fn show_turn_map(&mut self, id: &EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reply) = self.shown.as_ref().and_then(|s| s.map_reply.clone()) else {
            return;
        };
        if reply.entity_id() != *id
            || !self.can_open_tool(cx)
            || self.bringing()
            || self.thread.read(Reply::latest).as_ref() != Some(reply.read(cx))
        {
            return;
        }
        let theme = self.graph.read(cx).theme;
        let graph = cx.new(|_| Graph::new(theme));
        Self::subscribe_here(
            cx,
            &graph,
            window,
            |chat, graph, OpenFile(path), window, cx| {
                if let Page::TurnMap(map) = &chat.page
                    && map.graph == *graph
                {
                    chat.choose_map_file(map.visit(), path, window, cx);
                }
            },
        )
        .detach();
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter changed files"));
        cx.subscribe(&filter, |chat, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Page::TurnMap(map) = &mut chat.page
                && map.filter == input
            {
                map.filter_files(cx);
                cx.notify();
            }
        })
        .detach();
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        self.picker = None;
        let mut map = TurnMap {
            focus,
            reply,
            graph,
            revision: 0,
            screen: Screen::Loading,
            pending: None,
            stop: Stop::default(),
            files: Vec::new(),
            omitted: 0,
            filter,
            rows: Vec::new(),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            lines: ListState::new(0, ListAlignment::Top, px(60.)),
        };
        match map.reply.read(cx).pair.clone() {
            Err(why) => map.screen = Screen::Unavailable(why),
            Ok(pair) => {
                let visit = map.visit();
                let stop = map.stop.clone();
                map.pending = Some(cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_spawn(async move { compare(pair, &stop) })
                        .await;
                    let _ = this.update(cx, |chat, cx| {
                        let Some(map) = chat.turn_map(visit, cx) else {
                            return;
                        };
                        map.pending = None;
                        match result {
                            Ok(saved) => {
                                let root = map.reply.read(cx).root.clone();
                                map.graph.update(cx, |graph, cx| {
                                    graph.follow_changes(root, saved.paths, cx)
                                });
                                map.files = saved.files;
                                map.omitted = saved.omitted;
                                map.rows = (0..map.files.len()).collect();
                                map.screen = Screen::Map;
                            }
                            Err(why) => map.screen = Screen::Unavailable(why),
                        }
                        cx.notify();
                    });
                }));
            }
        }
        self.page = Page::TurnMap(Box::new(map));
        self.hold();
        cx.notify();
    }

    fn turn_map(&mut self, visit: Visit, cx: &App) -> Option<&mut TurnMap> {
        let Page::TurnMap(map) = &mut self.page else {
            return None;
        };
        if map.visit() != visit
            || self.thread.read(Reply::latest).as_ref() != Some(map.reply.read(cx))
        {
            return None;
        }
        Some(map)
    }

    fn choose_map_file(
        &mut self,
        visit: Visit,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(map) = self.turn_map(visit, cx) else {
            return;
        };
        if !matches!(map.screen, Screen::Map) || !map_path_allowed(path) {
            return;
        }
        let Ok(pair) = &map.reply.read(cx).pair else {
            return;
        };
        let target = pair.target.clone();
        map.revision += 1;
        map.focus.focus(window, cx);
        let (label, body) = match map
            .files
            .binary_search_by(|file| file.path.as_path().cmp(path))
        {
            Ok(index) => {
                if let Some(cursor) = map.rows.iter().position(|&row| row == index) {
                    map.cursor = cursor;
                    map.scroll.scroll_to_item(cursor, ScrollStrategy::Nearest);
                }
                let file = &map.files[index];
                let change = file.change.clone();
                let visit = map.visit();
                map.pending = Some(cx.spawn(async move |this, cx| {
                    let body = cx
                        .background_spawn(async move { Body::read(&target, &change) })
                        .await;
                    let _ = this.update(cx, |chat, cx| {
                        let Some(map) = chat.turn_map(visit, cx) else {
                            return;
                        };
                        let Screen::File { body: shown, .. } = &mut map.screen else {
                            return;
                        };
                        if let Body::Patch(patch) = &body {
                            map.lines.reset_with_uniform_height(
                                patch.rows.len(),
                                px(20. * text_size::scale(cx)),
                            );
                        }
                        *shown = body;
                        map.pending = None;
                        cx.notify();
                    });
                }));
                (
                    format!("{} · {}", file.kind(), file.label).into(),
                    Body::Reading,
                )
            }
            Err(_) => (name(path).into(), Body::Neighbor),
        };
        map.screen = Screen::File {
            path: path.to_owned(),
            label,
            body,
            error: None,
        };
        cx.notify();
    }

    fn open_current_file(
        &mut self,
        (visit, path): &(Visit, PathBuf),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(map) = self.turn_map(*visit, cx) else {
            return;
        };
        let Screen::File {
            path: selected,
            error,
            ..
        } = &mut map.screen
        else {
            return;
        };
        if map.pending.is_some() || selected != path {
            return;
        }
        let Ok(pair) = &map.reply.read(cx).pair else {
            return;
        };
        let workspace = Workspace::from(&pair.target);
        let visit = *visit;
        let path = path.clone();
        *error = None;
        map.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let check = cx
                .background_spawn(async move {
                    let cwd = workspace.check().map_err(String::from)?;
                    if cwd.path() != workspace.path() {
                        return Err("The project folder is missing from this copy.".into());
                    }
                    open_relative(cwd.path(), &path).map_err(|why| {
                        format!("Couldn’t open this file in the current copy. {why}")
                    })?;
                    Ok::<_, String>((cwd, path))
                })
                .await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |chat, cx| {
                    let Some(map) = chat.turn_map(visit, cx) else {
                        return;
                    };
                    map.pending = None;
                    cx.notify();
                    let Screen::File { error, .. } = &mut map.screen else {
                        return;
                    };
                    match check {
                        Ok((cwd, path)) if map.focus.contains_focused(window, cx) => {
                            chat.tools.active = None;
                            chat.close_turn_map(window, cx);
                            chat.ready(cwd, Opening::File(path, None), window, cx);
                        }
                        Ok(_) => {}
                        Err(why) => *error = Some(why),
                    }
                })
            });
        }));
        cx.notify();
    }

    pub(super) fn close_turn_map(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Page::TurnMap(map) = &self.page else {
            return;
        };
        let focused = map.focus.contains_focused(window, cx);
        self.page = Page::Chat;
        self.hold();
        if focused {
            self.focus_draft(window, cx);
        }
        cx.notify();
    }

    pub(super) fn escape_turn_map(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Page::TurnMap(map) = &mut self.page else {
            return;
        };
        if matches!(map.screen, Screen::File { .. }) {
            map.revision += 1;
            map.pending = None;
            map.screen = Screen::Map;
        } else if map.filter.focus_handle(cx).is_focused(window)
            || !map.filter.read(cx).value().is_empty()
        {
            map.filter
                .update(cx, |input, cx| input.set_value("", window, cx));
            map.filter_files(cx);
        } else {
            return self.close_turn_map(window, cx);
        }
        map.focus.focus(window, cx);
        cx.notify();
    }
}

impl TurnMap {
    fn visit(&self) -> Visit {
        (self.graph.entity_id(), Serial(self.revision))
    }

    pub(super) fn find(&self, window: &mut Window, cx: &mut Context<Chat>) -> bool {
        if !matches!(self.screen, Screen::Map) || self.files.is_empty() {
            return false;
        }
        self.filter.update(cx, |input, cx| {
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        true
    }

    fn filter_files(&mut self, cx: &App) {
        let query = Key::new(&self.filter.read(cx).value());
        self.rows = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| search::matches(&query, &[&file.key]))
            .map(|(index, _)| index)
            .collect();
        self.cursor = 0;
        self.scroll = UniformListScrollHandle::new();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Chat>) {
        if let Some(last) = self.rows.len().checked_sub(1) {
            self.cursor = self.cursor.saturating_add_signed(by).min(last);
            self.scroll
                .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
            cx.notify();
        }
    }
}

impl Chat {
    fn map_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Page::TurnMap(map) = &self.page else {
            return;
        };
        if let Some(&index) = map.rows.get(map.cursor) {
            let path = map.files[index].path.clone();
            self.choose_map_file(map.visit(), &path, window, cx);
        }
    }

    fn map_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Page::TurnMap(map) = &mut self.page else {
            return;
        };
        let key = &event.keystroke;
        if key.modifiers.modified() {
            return;
        }
        match key.key.as_str() {
            "escape" if !event.is_held => self.escape_turn_map(window, cx),
            _ if map.filter.focus_handle(cx).is_focused(window) => return,
            "up" | "down" | "pageup" | "pagedown" => {
                let down = key.key.ends_with("down");
                let page = key.key.starts_with("page");
                if matches!(map.screen, Screen::Map) {
                    let by = if page {
                        let height = map.scroll.0.borrow().base_handle.bounds().size.height;
                        (f32::from(height) / (32. * text_size::scale(cx)))
                            .floor()
                            .max(1.) as isize
                    } else {
                        1
                    };
                    map.step(if down { by } else { -by }, cx);
                } else if matches!(
                    map.screen,
                    Screen::File {
                        body: Body::Patch(_),
                        ..
                    }
                ) {
                    let line = px(20. * text_size::scale(cx));
                    let by = if page {
                        (map.lines.viewport_bounds().size.height - line).max(line)
                    } else {
                        line
                    };
                    map.lines.scroll_by(if down { by } else { -by });
                    cx.notify();
                }
            }
            "/" if !event.is_held => {
                map.find(window, cx);
            }
            "enter" if !event.is_held => self.map_selection(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}
