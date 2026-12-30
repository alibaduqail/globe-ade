//! A folder browser and a read-only preview share the chat's working directory.
use crate::{
    document::Edit,
    files::{
        Edited, Folder, Listing,
        preview::{Content, Preview, preview},
    },
    glyph,
    live::Coloured,
    open::{self, Kind, Task as Handover},
    press::{Fixed, Press, Serial, Subject},
    search::Key,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{
    Editor, EditorState, Enter, Input, InputEvent, InputState, MoveDown, MoveUp, Search,
};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub(crate) struct Attach(pub PathBuf);
impl EventEmitter<Attach> for Explorer {}
impl EventEmitter<Edit> for Explorer {}

pub(crate) enum Navigate {
    Browse,
    Open(PathBuf, Option<usize>),
}
impl EventEmitter<Navigate> for Explorer {}

/// A reload can replace the text under a click or an open command bar.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct EditTarget {
    pub path: PathBuf,
    editor: EntityId,
    revision: Serial,
}
impl Subject for EditTarget {}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Entry {
    path: PathBuf,
    folder: bool,
}

impl Subject for Entry {}

pub(crate) struct Explorer {
    cwd: PathBuf,
    /// The name of the project. The folder of a worktree only has an id.
    name: String,
    window: AnyWindowHandle,
    search: Entity<InputState>,
    folder: Entity<Folder>,
    /// The list that the rows were made from.
    shown: Option<Arc<Listing>>,
    /// Looks for what is typed. Typing on drops it, so that no late result shows.
    finding: Option<Task<()>>,
    directory: PathBuf,
    rows: Vec<Entry>,
    cursor: usize,
    scroll: UniformListScrollHandle,
    preview: Option<Opened>,
    preview_focus: FocusHandle,
    tabbed: bool,
    edit_blocked: Option<&'static str>,
}

/// The file on screen.
struct Opened {
    path: PathBuf,
    target: Option<PathBuf>,
    /// Loading again keeps what is shown until there is something newer.
    view: Option<View>,
    /// How large the file is and how much of it is shown.
    note: String,
    cut: bool,
    wrap: bool,
    /// Why another program didn't get it.
    refused: Option<String>,
    // Opening something else drops it. A late result can no longer update the
    // view, even when reopening the same file.
    loading: Option<Task<()>>,
    revision: Serial,
}

impl Opened {
    fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.path).chain(&self.target)
    }
}

enum View {
    Text(Entity<EditorState>),
    Picture {
        image: Arc<RenderImage>,
        clear: bool,
    },
    Nothing(String),
    Failed(String),
}

/// Text that somebody wrote in paragraphs, each of them one long line.
fn is_prose(path: &Path) -> bool {
    let end = path.extension().unwrap_or_default().to_ascii_lowercase();
    let prose = ["", "adoc", "markdown", "md", "org", "rst", "tex", "txt"];
    prose.iter().any(|prose| end == *prose)
}

/// `src/app.ts:42` names a line of a file, as compilers write it.
fn split_line(query: &str) -> (&str, Option<usize>) {
    let mut path = query;
    let mut line = None;
    // A column can come after the line.
    for _ in 0..2 {
        let Some((before, number)) = path.rsplit_once(':') else {
            break;
        };
        let Ok(number) = number.parse::<usize>() else {
            break;
        };
        (path, line) = (before, Some(number.max(1)));
    }
    (path, line)
}

/// The bytes of a line, counted from 1.
fn line_range(text: &str, line: usize) -> Option<Range<usize>> {
    let mut start = 0;
    for (i, content) in text.split('\n').enumerate() {
        if i + 1 == line {
            return Some(start..start + content.len());
        }
        start += content.len() + 1;
    }
    None
}

impl Explorer {
    pub(crate) fn root(&self) -> &Path {
        &self.cwd
    }

    pub(crate) fn new(
        cwd: PathBuf,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search all files"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.cursor = 0;
                this.scroll = UniformListScrollHandle::new();
                this.filter(cx);
            }
        })
        .detach();
        let folder = Folder::at(&cwd, cx);
        cx.observe(&folder, |this, _, cx| this.listed(cx)).detach();
        cx.subscribe(&folder, |this, _, Edited(paths), cx| {
            if let Some(opened) = &this.preview
                && paths
                    .as_ref()
                    .is_none_or(|edited| opened.paths().any(|p| edited.contains(p)))
            {
                this.reload(cx);
            }
        })
        .detach();
        cx.on_release(|this, cx| this.drop_picture(cx)).detach();
        // File tabs start a preview before the first frame. They share folder
        // updates with the picker, but never need a copy of its rows.
        cx.defer_in(window, |this, _, cx| this.listed(cx));
        Self {
            cwd,
            name,
            window: window.window_handle(),
            search,
            folder,
            shown: None,
            finding: None,
            directory: PathBuf::new(),
            rows: Vec::new(),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            preview: None,
            preview_focus: cx.focus_handle(),
            tabbed: false,
            edit_blocked: None,
        }
    }

    pub(crate) fn in_tabs(mut self) -> Self {
        self.tabbed = true;
        self
    }

    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.preview {
            Some(Opened {
                view: Some(View::Text(editor)),
                ..
            }) => editor.focus_handle(cx),
            Some(_) => self.preview_focus.clone(),
            None => self.search.focus_handle(cx),
        }
    }

    /// Goes to the search of what is on screen: the words of a file, or the files.
    pub(crate) fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.preview.as_ref().map(|opened| &opened.view) {
            Some(Some(View::Text(editor))) => {
                editor.focus_handle(cx).focus(window, cx);
                window.dispatch_action(Box::new(Search), cx);
            }
            Some(_) => self.back(window, cx),
            None => self.search.update(cx, |search, cx| {
                search.select_all(window, cx);
                search.focus(window, cx);
            }),
        }
    }

    /// The folder has a new list.
    fn listed(&mut self, cx: &mut Context<Self>) {
        let listing = self.folder.read(cx).listing.clone();
        let same = match (&self.shown, &listing) {
            (Some(shown), Some(listing)) => shown == listing,
            _ => false,
        };
        let had = std::mem::replace(&mut self.shown, listing);
        if same {
            return;
        }
        if let (Some(opened), Some(had), Some(now)) = (&self.preview, had, &self.shown)
            && opened
                .paths()
                .any(|p| had.paths.binary_search(p).is_ok() && now.paths.binary_search(p).is_err())
        {
            // It is gone, and the text on screen should not look as if it weren't.
            self.reload(cx);
        }
        self.filter(cx);
    }

    pub(crate) fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.load(path, None, false, cx);
    }

    /// Opens a file with a line of it in view, counted from 1.
    pub(crate) fn open_at(&mut self, path: PathBuf, line: usize, cx: &mut Context<Self>) {
        self.load(path, Some(line), false, cx);
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(opened) = &self.preview {
            self.load(opened.path.clone(), None, true, cx);
        }
    }

    fn load(&mut self, path: PathBuf, line: Option<usize>, again: bool, cx: &mut Context<Self>) {
        let root = self.cwd.clone();
        let window = self.window;
        let relative = path.clone();
        let task = cx.spawn(async move |this, cx| {
            let read = async move {
                let found = preview(&root, &relative);
                let range = match (&found, line) {
                    (
                        Ok(Preview {
                            content: Content::Text(text),
                            ..
                        }),
                        Some(line),
                    ) => line_range(text, line),
                    _ => None,
                };
                let colours = match &found {
                    Ok(Preview {
                        content: Content::Text(text),
                        ..
                    }) => Some(Coloured::new(&relative, text)),
                    _ => None,
                };
                (found, range, colours)
            };
            let (found, range, colours) = cx.background_spawn(read).await;
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    let missing = line.filter(|_| range.is_none());
                    this.show(found, range, colours, window, cx);
                    if let (Some(line), Some(opened)) = (missing, &mut this.preview)
                        && matches!(opened.view, Some(View::Text(_)))
                    {
                        opened.note = format!("Line {line} is not shown  ·  {}", opened.note);
                    }
                })
            });
        });
        if again && let Some(opened) = &mut self.preview {
            opened.loading = Some(task);
            cx.notify();
            return;
        }
        self.drop_picture(cx);
        self.preview = Some(Opened {
            wrap: is_prose(&path),
            path,
            target: None,
            view: None,
            note: String::new(),
            cut: false,
            refused: None,
            loading: Some(task),
            revision: Serial(0),
        });
        cx.notify();
    }

    fn show(
        &mut self,
        found: Result<Preview, String>,
        line: Option<Range<usize>>,
        colours: Option<Coloured>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_picture(cx);
        let Some(opened) = &mut self.preview else {
            return;
        };
        opened.loading = None;
        opened.revision.0 += 1;
        cx.notify();
        let (content, note) = match found {
            Ok(preview) => {
                opened.target = preview.target;
                opened.cut = preview.cut;
                (preview.content, preview.note)
            }
            Err(error) => {
                (opened.note, opened.cut) = (String::new(), false);
                opened.view = Some(View::Failed(error));
                return;
            }
        };
        opened.note = note;
        let text = match content {
            Content::Text(text) => text,
            Content::Picture { image, clear } => {
                opened.view = Some(View::Picture { image, clear });
                return;
            }
            Content::Nothing(why) => {
                opened.view = Some(View::Nothing(why));
                return;
            }
        };
        let styles = colours.map(|colours| colours.styles()).unwrap_or_default();
        if let Some(View::Text(editor)) = &opened.view {
            // The file changed while someone reads it. Stay at the same place.
            editor.update(cx, |editor, cx| {
                if editor.value() != text {
                    let place = editor.scroll_offset();
                    editor.set_value(text, window, cx);
                    // The old ones went with the old text.
                    editor.create_decorations_collection(styles, cx);
                    editor.set_scroll_offset(place, cx);
                }
            });
            return;
        }
        let wrap = opened.wrap;
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(wrap)
                .searchable(true)
                .placeholder("Empty file")
                .default_value(text);
            editor.create_decorations_collection(styles, cx);
            if let Some(line) = line {
                editor.set_selected_range_with_direction(line, true, cx);
            }
            editor
        });
        if self.preview_focus.is_focused(window) {
            editor.focus_handle(cx).focus(window, cx);
        }
        opened.view = Some(View::Text(editor));
    }

    /// Gives back the memory that a picture takes on the graphics card.
    fn drop_picture(&mut self, cx: &mut App) {
        if let Some(opened) = &mut self.preview
            && matches!(opened.view, Some(View::Picture { .. }))
            && let Some(View::Picture { image, .. }) = opened.view.take()
        {
            cx.drop_image(image, None);
        }
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.finding = None;
        if self.tabbed && self.preview.is_some() {
            return;
        }
        let Some(listing) = self.shown.clone() else {
            self.rows.clear();
            return;
        };
        let typed = self.search.read(cx).value();
        let query = Key::new(split_line(typed.trim()).0);
        if !query.is_empty() {
            let find = async move { listing.find(&query) };
            self.finding = Some(cx.spawn(async move |this, cx| {
                let found = cx.background_spawn(find).await;
                let _ = this.update(cx, |this, cx| {
                    let rows = found.into_iter().map(|path| Entry {
                        path,
                        folder: false,
                    });
                    this.set_rows(rows.collect());
                    this.finding = None;
                    cx.notify();
                });
            }));
            return;
        }
        // The sorted paths group each directory's descendants together.
        let mut rows = Vec::<Entry>::new();
        let mut files = Vec::new();
        for path in &listing.paths {
            let Ok(relative) = path.strip_prefix(&self.directory) else {
                continue;
            };
            let mut parts = relative.iter();
            let Some(first) = parts.next() else { continue };
            if parts.next().is_some() {
                if rows.last().and_then(|row| row.path.file_name()) != Some(first) {
                    rows.push(Entry {
                        path: self.directory.join(first),
                        folder: true,
                    });
                }
            } else {
                files.push(Entry {
                    path: path.clone(),
                    folder: false,
                });
            }
        }
        rows.extend(files);
        self.set_rows(rows);
    }

    /// The cursor stays on its file when others come and go.
    fn set_rows(&mut self, rows: Vec<Entry>) {
        let on = self.rows.get(self.cursor).filter(|_| self.cursor > 0);
        let place = on.and_then(|on| rows.iter().position(|row| row == on));
        let last = rows.len().saturating_sub(1);
        self.cursor = place.unwrap_or(self.cursor.min(last));
        self.rows = rows;
    }

    fn enter(&mut self, directory: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.directory = directory;
        self.cursor = 0;
        self.scroll = UniformListScrollHandle::new();
        self.filter(cx);
        self.focus_handle(cx).focus(window, cx);
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let n = self.rows.len();
        if n > 0 {
            self.cursor = (self.cursor + if forward { 1 } else { n - 1 }) % n;
            self.scroll
                .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn choose(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if entry.folder {
            return self.enter(entry.path.clone(), window, cx);
        }
        if let Some(i) = self.rows.iter().position(|row| row == entry) {
            self.cursor = i;
        }
        let typed = self.search.read(cx).value();
        let line = split_line(typed.trim()).1;
        if self.tabbed {
            cx.emit(Navigate::Open(entry.path.clone(), line));
            return;
        }
        match line {
            Some(line) => self.open_at(entry.path.clone(), line, cx),
            None => self.open(entry.path.clone(), cx),
        }
        self.focus_handle(cx).focus(window, cx);
    }

    fn row(&self, i: usize, searching: bool, view: Entity<Self>) -> Stateful<Div> {
        let entry = &self.rows[i];
        let path = entry.path.to_string_lossy().into_owned();
        let name = entry
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let link = self.shown.as_ref().and_then(|l| l.links.get(&entry.path));
        div()
            .id(format!("entry-{path}"))
            .debug_selector(|| format!("explorer-row-{i}"))
            .role(Role::ListBoxOption)
            .aria_label(path.clone())
            .aria_selected(self.cursor == i)
            .flex()
            .items_center()
            .w_full()
            .h(ui::pt(33.))
            .px(px(10.))
            .gap(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .map(|s| match self.cursor == i {
                true => s.bg(ui::SELECTED),
                false => s.hover(|s| s.bg(ui::HOVER)),
            })
            .child(
                div().w(ui::pt(16.)).flex_shrink_0().children(
                    match (entry.folder, link) {
                        (true, _) => Some(glyph::FILES),
                        (_, Some(_)) => Some(glyph::AWAY),
                        _ => None,
                    }
                    .map(|icon| icon.draw(ui::pt(16.), ui::ACCENT)),
                ),
            )
            .child(
                div()
                    .min_w_0()
                    .when(link.is_none(), |s| s.flex_1())
                    .truncate()
                    .map(|s| match searching {
                        // The name is at the end.
                        true => s.text_ellipsis_start(),
                        false => s.text_ellipsis_middle(),
                    })
                    .when(entry.folder, |s| s.font_weight(FontWeight::MEDIUM))
                    .child(if searching { path } else { name }),
            )
            .children(link.map(|target| {
                div()
                    .debug_selector(|| format!("explorer-link-{i}"))
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_ellipsis_start()
                    .text_color(ui::MUTED)
                    .child(format!("link to {}", ui::path(target)))
            }))
            .acts_on(entry.clone())
            .on_click(move |entry, window, cx| {
                view.update(cx, |this, cx| this.choose(entry, window, cx))
            })
    }

    fn browser(&self, cx: &Context<Self>) -> Div {
        let searching = !self.search.read(cx).value().trim().is_empty();
        let location = if searching {
            "Search results".to_owned()
        } else if self.directory.as_os_str().is_empty() {
            self.name.clone()
        } else {
            self.directory.display().to_string()
        };
        let toolbar = bar()
            .child(
                div()
                    .debug_selector(|| "explorer-search".into())
                    .flex_1()
                    .min_w_0()
                    .child(
                        Input::new(&self.search)
                            .cleanable(true)
                            .aria_label("Search all files"),
                    ),
            )
            .child(
                button("explorer-refresh", "Refresh")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.folder.update(cx, |folder, _| folder.look_again());
                    })),
            );
        let location = bar()
            .when(!searching && self.directory.parent().is_some(), |s| {
                s.child(
                    button("explorer-up", "Up one folder")
                        .icon(glyph::UP)
                        .small()
                        .acts_on(self.directory.clone())
                        .on_click(cx.listener(|this, _, window, cx| {
                            let above = this.directory.parent().unwrap_or(Path::new(""));
                            this.enter(above.to_owned(), window, cx);
                        })),
                )
            })
            .child(
                div()
                    .debug_selector(|| "explorer-place".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_start()
                    .child(location),
            )
            .text_color(ui::MUTED);
        let limit = self.shown.as_ref().and_then(|listing| listing.limit());
        let limit = limit.map(|text| {
            div()
                .debug_selector(|| "explorer-limit".into())
                .flex_shrink_0()
                .px(px(18.))
                .py(px(8.))
                .text_size(ui::pt(12.))
                .text_color(ui::WARNING)
                .child(text)
        });
        let view = cx.entity();
        let body = div()
            .id("explorer-list")
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .px(px(8.));
        let note = |text: &'static str| div().px(px(10.)).text_color(ui::MUTED).child(text);
        let folder = self.folder.read(cx);
        let body = if let Some(error) = &folder.error {
            body.child(error_label(error))
        } else if self.shown.is_none() {
            body.child(note("Loading files…"))
        } else if !self.rows.is_empty() {
            body.role(Role::ListBox).aria_label("Files").child(
                uniform_list("explorer-rows", self.rows.len(), move |range, _, cx| {
                    let this = view.read(cx);
                    range
                        .map(|i| this.row(i, searching, view.clone()))
                        .collect()
                })
                .track_scroll(&self.scroll)
                .size_full(),
            )
        } else if self.finding.is_some() {
            body.child(note("Searching…"))
        } else {
            body.debug_selector(|| "explorer-empty".into())
                .child(note(match searching {
                    true => "No matching files.",
                    false => "No files in this folder.",
                }))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                if let Some(entry) = this.rows.get(this.cursor).cloned() {
                    this.choose(&entry, window, cx);
                }
            }))
            .child(toolbar)
            .child(location)
            .child(body)
            .children(limit)
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabbed {
            cx.emit(Navigate::Browse);
            return;
        }
        self.drop_picture(cx);
        self.preview = None;
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Gives the file on screen to the program that the system has for it.
    fn hand_over(&mut self, path: &Path, cx: &mut Context<Self>) {
        let (root, file) = (self.cwd.clone(), path.to_owned());
        cx.spawn(async move |this, cx| {
            let check = async move { open::check(&root, &file) };
            let checked = cx.background_spawn(check).await;
            let _ = this.update(cx, |this, cx| {
                let done = checked.and_then(|task| open::start(task, cx));
                this.report(done, cx);
            });
        })
        .detach();
    }

    fn report(&mut self, done: Result<(), String>, cx: &mut Context<Self>) {
        if let Some(opened) = &mut self.preview {
            opened.refused = done.err();
            cx.notify();
        }
    }

    /// Opens the file where the cursor is.
    fn edit(&mut self, editor: open::Editor, path: &Path, cx: &mut Context<Self>) {
        let line = match self
            .preview
            .as_ref()
            .and_then(|opened| opened.view.as_ref())
        {
            Some(View::Text(text)) => text.read(cx).cursor_position().line as usize + 1,
            _ => 1,
        };
        let line = (line > 1).then_some(line);
        let done = open::start(Handover::Edit(editor, self.cwd.join(path), line), cx);
        self.report(done, cx);
    }

    pub(crate) fn block_edit(&mut self, reason: Option<&'static str>, cx: &mut Context<Self>) {
        if self.edit_blocked != reason {
            self.edit_blocked = reason;
            cx.notify();
        }
    }

    // A tab can finish reading a link before the folder lists it.
    fn is_link(&self, opened: &Opened) -> bool {
        opened.target.is_some()
            || self
                .shown
                .as_ref()
                .is_some_and(|list| list.links.contains_key(&opened.path))
    }

    fn preview_target(&self) -> Option<EditTarget> {
        let opened = self.preview.as_ref()?;
        let View::Text(editor) = opened.view.as_ref()? else {
            return None;
        };
        if opened.cut || self.is_link(opened) {
            return None;
        }
        Some(EditTarget {
            path: opened.path.clone(),
            editor: editor.entity_id(),
            revision: opened.revision,
        })
    }

    fn edit_unavailable(&self) -> Option<&'static str> {
        if self.preview.as_ref()?.loading.is_some() {
            Some("Wait for the preview to refresh.")
        } else {
            self.edit_blocked
        }
    }

    pub(crate) fn edit_target(&self) -> Option<EditTarget> {
        self.preview_target()
            .filter(|_| self.edit_unavailable().is_none())
    }

    /// The command can travel through the chat while a watcher refreshes the preview.
    pub(crate) fn still_previews(&self, edit: &Edit, cx: &App) -> bool {
        self.cwd == edit.root
            && self
                .edit_target()
                .is_some_and(|target| target.path == edit.path)
            && matches!(
                self.preview.as_ref().and_then(|p| p.view.as_ref()),
                Some(View::Text(editor)) if editor.read(cx).text() == &*edit.preview
            )
    }

    pub(crate) fn edit_here(&self, target: &EditTarget, cx: &mut Context<Self>) {
        if self.edit_target().as_ref() != Some(target) {
            return;
        }
        if let Some(View::Text(editor)) = self.preview.as_ref().and_then(|p| p.view.as_ref()) {
            let editor = editor.read(cx);
            let edit = Edit {
                root: self.cwd.clone(),
                path: target.path.clone(),
                preview: editor.value(),
                line: editor.cursor_position().line as usize + 1,
            };
            cx.emit(edit);
        }
    }

    /// What can be done with the file, and how much of it is on screen.
    fn actions(&self, opened: &Opened, cx: &mut Context<Self>) -> Div {
        let path = &opened.path;
        let text = matches!(opened.view, Some(View::Text(_)));
        let failed = matches!(opened.view, None | Some(View::Failed(_)));
        let editor = open::editor(cx).filter(|_| text);
        let kind = open::kind(path);
        let can_open = !failed && !self.is_link(opened) && (kind.is_some() || editor.is_none());
        div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .px(px(12.))
            .py(px(7.))
            .gap(px(6.))
            .child(
                div()
                    .debug_selector(|| "explorer-note".into())
                    .flex_1()
                    .min_w(ui::pt(150.))
                    .text_size(ui::pt(12.))
                    .text_color(if opened.cut { ui::WARNING } else { ui::MUTED })
                    .child(opened.note.clone()),
            )
            .when(text, |s| {
                s.child(
                    button("explorer-wrap", "Wrap lines")
                        .small()
                        .selected(opened.wrap)
                        .acts_on(path.clone())
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(opened) = &mut this.preview
                                && let Some(View::Text(editor)) = &opened.view
                            {
                                opened.wrap = !opened.wrap;
                                let wrap = opened.wrap;
                                editor.update(cx, |e, cx| e.set_soft_wrap(wrap, window, cx));
                                cx.notify();
                            }
                        })),
                )
            })
            .children(self.preview_target().map(|target| {
                button("explorer-edit-here", "Edit here")
                    .small()
                    .when_some(self.edit_unavailable(), |button, why| button.off(why))
                    .acts_on(target)
                    .on_click(cx.listener(|this, target, _, cx| this.edit_here(target, cx)))
            }))
            .when(can_open, |s| {
                let title = match kind {
                    Some(Kind::Page) => "Open in browser",
                    _ => "Open",
                };
                s.child(
                    button("explorer-open", title)
                        .small()
                        .when(kind.is_none(), |button| {
                            button.off("Globe doesn’t open programs, scripts or unknown files")
                        })
                        .acts_on(path.clone())
                        .on_click(cx.listener(|this, path: &PathBuf, _, cx| {
                            this.hand_over(path, cx);
                        })),
                )
            })
            .children(editor.map(|editor| {
                button("explorer-edit", editor.title)
                    .small()
                    .acts_on(path.clone())
                    .on_click(cx.listener(move |this, path: &PathBuf, _, cx| {
                        this.edit(editor.clone(), path, cx);
                    }))
            }))
            .child(
                button("explorer-show", open::SHOW)
                    .small()
                    .acts_on(path.clone())
                    .on_click(cx.listener(|this, path: &PathBuf, _, cx| {
                        let done = open::start(Handover::Show(this.cwd.join(path)), cx);
                        this.report(done, cx);
                    })),
            )
    }

    fn file(&self, opened: &Opened, cx: &mut Context<Self>) -> Stateful<Div> {
        let path = &opened.path;
        let toolbar = bar()
            .child(
                button("explorer-back", "‹ Files")
                    .name("Back to files")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.back(w, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_start()
                    .child(path.display().to_string()),
            )
            .child(
                button("explorer-attach", "Add to chat")
                    .main()
                    .acts_on(path.clone())
                    .on_click(
                        cx.listener(|_, path: &PathBuf, _, cx| cx.emit(Attach(path.clone()))),
                    ),
            );
        let viewer = div().flex_1().min_h_0().overflow_hidden().p(px(8.));
        let note = |text: String| div().px(px(10.)).text_color(ui::MUTED).child(text);
        let viewer = match &opened.view {
            None => viewer.child(note("Opening file…".into())),
            Some(View::Failed(error)) => viewer.child(error_label(error)),
            Some(View::Nothing(why)) => viewer
                .debug_selector(|| "explorer-nothing".into())
                .child(note(why.clone())),
            Some(View::Picture { image, clear }) => viewer
                .debug_selector(|| "explorer-picture".into())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(ImageSource::Render(image.clone()))
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::ScaleDown)
                        // Most drawings with a clear ground are made for paper.
                        .when(*clear, |s| s.bg(white())),
                ),
            Some(View::Text(editor)) => viewer.debug_selector(|| "explorer-preview".into()).child(
                Editor::new(editor)
                    .readonly(true)
                    .bordered(false)
                    .h(relative(1.))
                    .font_family(ui::code(cx))
                    .text_size(ui::pt(12.))
                    .aria_label("File preview"),
            ),
        };
        div()
            .id(format!("preview-{}", path.display()))
            .track_focus(&self.preview_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.back(window, cx);
                }
            }))
            .child(toolbar)
            .child(self.actions(opened, cx))
            .children(opened.refused.as_deref().map(|why| {
                error_label(why)
                    .debug_selector(|| "explorer-refused".into())
                    .pb(px(6.))
            }))
            .child(viewer)
    }
}

impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.window != window.window_handle() {
            self.window = window.window_handle();
            if self
                .preview
                .as_ref()
                .is_some_and(|opened| opened.loading.is_some())
            {
                self.reload(cx);
            }
        }
        // The folder is followed for as long as this is drawn in every frame.
        let folder = self.folder.clone();
        window.use_keyed_state("explorer-files", cx, |_, cx| {
            folder.update(cx, |folder, cx| folder.need(cx))
        });
        match &self.preview {
            Some(opened) => self.file(opened, cx),
            None => self.browser(cx).id("explorer-browser"),
        }
        .debug_selector(|| "explorer".into())
        .size_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        .text_size(ui::pt(13.))
        .text_color(ui::STRONG)
    }
}

fn bar() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(ui::pt(44.))
        .px(px(12.))
        .gap(px(8.))
}

fn error_label(message: &str) -> Div {
    div()
        .debug_selector(|| "explorer-error".into())
        .px(px(10.))
        .text_color(ui::DANGER)
        .child(message.to_owned())
}

#[cfg(test)]
mod tests;
