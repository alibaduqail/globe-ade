//! A folder browser and a read-only preview share the chat's working directory.
use crate::{
    files,
    press::{Fixed, Press, Subject},
};
use gpui::{prelude::*, *};
use gpui_component::input::{
    Editor, EditorState, Enter, Input, InputEvent, InputState, MoveDown, MoveUp,
};
use std::path::PathBuf;

#[derive(Clone)]
pub(crate) struct Attach(pub PathBuf);
impl EventEmitter<Attach> for Explorer {}

// Replacing a scan or closing a preview drops its GPUI task. A late result
// can no longer update the view, even when reopening the same file.
enum Load<T> {
    Pending { _task: Task<()> },
    Ready(T),
    Failed(String),
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Entry {
    path: PathBuf,
    folder: bool,
}

impl Subject for Entry {}

pub(crate) struct Explorer {
    cwd: PathBuf,
    window: AnyWindowHandle,
    search: Entity<InputState>,
    files: Load<Vec<PathBuf>>,
    directory: PathBuf,
    rows: Vec<Entry>,
    cursor: usize,
    scroll: UniformListScrollHandle,
    preview: Option<(PathBuf, Load<Entity<EditorState>>)>,
    preview_focus: FocusHandle,
}

impl Explorer {
    pub(crate) fn new(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search all files"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter(cx);
            }
        })
        .detach();
        Self {
            files: Self::scan(cwd.clone(), cx),
            cwd,
            window: window.window_handle(),
            search,
            directory: PathBuf::new(),
            rows: Vec::new(),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            preview: None,
            preview_focus: cx.focus_handle(),
        }
    }

    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.preview {
            Some((_, Load::Ready(editor))) => editor.focus_handle(cx),
            Some(_) => self.preview_focus.clone(),
            None => self.search.focus_handle(cx),
        }
    }

    fn scan(root: PathBuf, cx: &mut Context<Self>) -> Load<Vec<PathBuf>> {
        let task = cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { files::scan(&root) }).await;
            let _ = this.update(cx, |this, cx| {
                this.files = match result {
                    Ok(paths) => Load::Ready(paths),
                    Err(error) => Load::Failed(error),
                };
                this.filter(cx);
            });
        });
        Load::Pending { _task: task }
    }

    pub(crate) fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let root = self.cwd.clone();
        let window = self.window;
        let relative = path.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { files::preview(&root, &relative) })
                .await;
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    let Some((_, content)) = &mut this.preview else {
                        return;
                    };
                    *content = match result {
                        Ok(text) => {
                            let editor = cx.new(|cx| {
                                EditorState::new(window, cx)
                                    .line_number(true)
                                    .soft_wrap(false)
                                    .placeholder("Empty file")
                                    .default_value(text)
                            });
                            if this.preview_focus.is_focused(window) {
                                editor.focus_handle(cx).focus(window, cx);
                            }
                            Load::Ready(editor)
                        }
                        Err(error) => Load::Failed(error),
                    };
                    cx.notify();
                })
            });
        });
        self.preview = Some((path, Load::Pending { _task: task }));
        cx.notify();
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        self.cursor = 0;
        self.scroll = UniformListScrollHandle::new();
        self.rows.clear();
        cx.notify();
        let Load::Ready(paths) = &self.files else {
            return;
        };
        let query = self.search.read(cx).value().trim().to_lowercase();
        if !query.is_empty() {
            self.rows.extend(
                paths
                    .iter()
                    .filter(|path| path.to_string_lossy().to_lowercase().contains(&query))
                    .map(|path| Entry {
                        path: path.clone(),
                        folder: false,
                    }),
            );
            return;
        }
        // The sorted paths group each directory's descendants together.
        let mut files = Vec::new();
        for path in paths {
            let Ok(relative) = path.strip_prefix(&self.directory) else {
                continue;
            };
            let mut parts = relative.iter();
            let Some(first) = parts.next() else { continue };
            if parts.next().is_some() {
                if self.rows.last().and_then(|row| row.path.file_name()) != Some(first) {
                    self.rows.push(Entry {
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
        self.rows.extend(files);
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
            self.directory.clone_from(&entry.path);
            self.filter(cx);
        } else {
            if let Some(i) = self.rows.iter().position(|row| row == entry) {
                self.cursor = i;
            }
            self.open(entry.path.clone(), cx);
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
        div()
            .id(format!("entry-{path}"))
            .debug_selector(|| format!("explorer-row-{i}"))
            .role(Role::ListBoxOption)
            .aria_label(path.clone())
            .aria_selected(self.cursor == i)
            .flex()
            .items_center()
            .w_full()
            .h(px(33.))
            .px(px(10.))
            .gap(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(self.cursor == i, |s| s.bg(rgba(0xb9a2ff26)))
            .hover(|s| s.bg(rgba(0xffffff18)))
            .child(
                div()
                    .w(px(14.))
                    .text_color(rgb(0xcebbff))
                    .child(if entry.folder { "▸" } else { "" }),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_ellipsis_middle()
                    .when(entry.folder, |s| {
                        s.text_color(rgb(0xd5cafc)).font_weight(FontWeight::MEDIUM)
                    })
                    .child(if searching { path } else { name }),
            )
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
            self.cwd
                .file_name()
                .unwrap_or(self.cwd.as_os_str())
                .to_string_lossy()
                .into_owned()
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
                        this.files = Self::scan(this.cwd.clone(), cx);
                        this.filter(cx);
                    })),
            );
        let location = bar()
            .when(!searching && self.directory.parent().is_some(), |s| {
                s.child(
                    button("explorer-up", "↑  Up")
                        .acts_on(self.directory.clone())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.directory.pop();
                            this.filter(cx);
                            this.focus_handle(cx).focus(window, cx);
                        })),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .child(location),
            )
            .when(
                matches!(&self.files, Load::Ready(paths) if paths.len() == files::MAX_FILES),
                |s| s.child(format!("First {} files only", files::MAX_FILES)),
            )
            .text_color(rgb(0xbab5ca));
        let view = cx.entity();
        let body = div()
            .id("explorer-list")
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .px(px(8.));
        let body = match &self.files {
            Load::Pending { .. } => body.child("Loading files…"),
            Load::Failed(error) => body.child(error_label(error)),
            Load::Ready(_) if self.rows.is_empty() => body
                .debug_selector(|| "explorer-empty".into())
                .child(if searching {
                    "No matching files."
                } else {
                    "No files in this folder."
                }),
            Load::Ready(_) => body.role(Role::ListBox).aria_label("Files").child(
                uniform_list("explorer-rows", self.rows.len(), move |range, _, cx| {
                    let this = view.read(cx);
                    range
                        .map(|i| this.row(i, searching, view.clone()))
                        .collect()
                })
                .track_scroll(&self.scroll)
                .size_full(),
            ),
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
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview = None;
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .debug_selector(|| "explorer".into())
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .text_color(rgb(0xeeeaf6));
        let Some((path, content)) = &self.preview else {
            return panel.id("explorer-browser").child(self.browser(cx));
        };
        let toolbar = bar()
            .child(
                button("explorer-back", "‹  Files")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.back(w, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .child(path.display().to_string()),
            )
            .child(
                button("explorer-refresh", "Refresh")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some((path, _)) = &this.preview {
                            this.open(path.clone(), cx);
                            this.preview_focus.focus(window, cx);
                        }
                    })),
            )
            .when(matches!(content, Load::Ready(_)), |s| {
                s.child(
                    button("explorer-attach", "Add to chat")
                        .bg(rgb(0x51476f))
                        .acts_on(path.clone())
                        .on_click(
                            cx.listener(|_, path: &PathBuf, _, cx| cx.emit(Attach(path.clone()))),
                        ),
                )
            });
        let viewer = div().flex_1().min_h_0().overflow_hidden().p(px(8.));
        let viewer = match content {
            Load::Pending { .. } => viewer.child("Opening file…"),
            Load::Failed(error) => viewer.child(error_label(error)),
            Load::Ready(editor) => viewer.debug_selector(|| "explorer-preview".into()).child(
                Editor::new(editor)
                    .readonly(true)
                    .bordered(false)
                    .h(relative(1.))
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .aria_label("File preview"),
            ),
        };
        panel
            .id(format!("preview-{}", path.display()))
            .track_focus(&self.preview_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.back(window, cx);
                }
            }))
            .child(toolbar)
            .child(viewer)
    }
}

fn bar() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(44.))
        .px(px(12.))
        .gap(px(8.))
}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(px(28.))
        .px(px(10.))
        .rounded(px(7.))
        .bg(rgba(0xffffff0d))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0xffffff26)))
        .child(label)
}

fn error_label(message: &str) -> Div {
    div()
        .debug_selector(|| "explorer-error".into())
        .text_color(rgb(0xffafa8))
        .child(message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::Explorer;
    use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
    use gpui_component::Root;
    use std::{fs, path::Path};
    use tempfile::tempdir;

    fn browser<'a>(
        cx: &'a mut TestAppContext,
        root: &Path,
    ) -> (Entity<Explorer>, &'a mut VisualTestContext) {
        let root = root.to_owned();
        cx.update(crate::initialize);
        let (host, cx) = cx.add_window_view(move |window, cx| {
            let explorer = cx.new(|cx| Explorer::new(root, window, cx));
            explorer.read(cx).focus_handle(cx).focus(window, cx);
            Root::new(explorer, window, cx)
        });
        let explorer = host.read_with(cx, |host, _| {
            host.view().clone().downcast::<Explorer>().unwrap()
        });
        cx.simulate_resize(size(px(420.), px(420.)));
        cx.run_until_parked();
        (explorer, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        assert!(
            cx.debug_bounds("explorer")
                .unwrap()
                .contains(&bounds.center())
        );
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn navigate_search_and_reference_a_file_at_minimum_size(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("README"), "hello").unwrap();
        fs::write(root.join("src/a.rs"), "first").unwrap();
        fs::write(root.join("src/b.rs"), "second").unwrap();
        let (view, cx) = browser(cx, root);
        let mut events = cx.events(&view);
        click(cx, "explorer-row-0");
        click(cx, "explorer-up");
        cx.simulate_input("SRC/");
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        let preview = cx.debug_bounds("explorer-preview").unwrap();
        assert!(preview.size.height > px(300.));
        assert!(preview.top() >= cx.debug_bounds("explorer-attach").unwrap().bottom());
        cx.simulate_keystrokes(if cfg!(target_os = "linux") {
            "ctrl-a x ctrl-a ctrl-c"
        } else {
            "cmd-a x cmd-a cmd-c"
        });
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("second")
        );
        click(cx, "explorer-attach");
        assert_eq!(events.try_recv().unwrap().0, Path::new("src/b.rs"));
        assert!(events.try_recv().is_err());
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("explorer-search").is_some());
        cx.simulate_input("missing");
        assert!(cx.debug_bounds("explorer-empty").is_some());
    }

    #[gpui::test]
    fn refresh_recovers_an_unavailable_folder_and_shows_the_preview_limit(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let root = dir.path().join("worktree");
        let (_, cx) = browser(cx, &root);
        assert!(cx.debug_bounds("explorer-error").is_some());
        fs::create_dir(&root).unwrap();
        fs::write(root.join("large.txt"), "example text\n".repeat(12000)).unwrap();
        click(cx, "explorer-refresh");
        click(cx, "explorer-row-0");
        cx.simulate_keystrokes(if cfg!(target_os = "linux") {
            "ctrl-a ctrl-c"
        } else {
            "cmd-a cmd-c"
        });
        assert!(
            cx.read_from_clipboard()
                .unwrap()
                .text()
                .unwrap()
                .contains("Preview limited")
        );
    }

    #[gpui::test]
    fn refresh_and_quick_open_show_only_the_latest_result(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let (view, cx) = browser(cx, root);
        assert!(cx.debug_bounds("explorer-empty").is_some());
        fs::write(root.join("file"), "hello").unwrap();
        click(cx, "explorer-refresh");
        click(cx, "explorer-row-0");
        assert!(cx.debug_bounds("explorer-preview").is_some());
        fs::write(root.join("file"), [0, 1]).unwrap();
        click(cx, "explorer-refresh");
        assert!(cx.debug_bounds("explorer-error").is_some());
        assert!(cx.debug_bounds("explorer-attach").is_none());
        fs::write(root.join("ok"), "").unwrap();
        view.update(cx, |this, cx| {
            this.open("file".into(), cx);
            this.open("ok".into(), cx);
        });
        cx.run_until_parked();
        let mut events = cx.events(&view);
        click(cx, "explorer-attach");
        assert_eq!(events.try_recv().unwrap().0, Path::new("ok"));
        assert!(cx.debug_bounds("explorer-error").is_none());
        click(cx, "explorer-back");
        assert!(cx.debug_bounds("explorer-search").is_some());
    }
}
