//! A local file has one editable buffer. The preview and the copy shown for
//! comparison can follow the disk without changing what the user is typing.
pub(crate) mod difference;
mod view;

use crate::{
    files::{
        Edited, Folder, Need,
        edit::{self, Saved, Snapshot},
    },
    live::Coloured,
};
use globe_core::git::Workspace;
use globe_engine::engine::ThreadHandle;
use gpui::{prelude::*, *};
use gpui_component::input::{EditorState, InputEvent, RopeExt, TextDecorationCollection};
use std::{path::PathBuf, time::Duration};

actions!(globe, [SaveFile]);

#[derive(Clone)]
pub(crate) struct Edit {
    pub root: PathBuf,
    pub path: PathBuf,
    pub preview: SharedString,
    pub line: usize,
}

pub(crate) struct Closed;
impl EventEmitter<Closed> for Document {}

/// Never follow the thread to a different checkout.
#[derive(Clone)]
struct Target {
    thread: ThreadHandle,
    workspace: Workspace,
    preview_root: PathBuf,
    path: PathBuf,
}

const MOVED: &str =
    "Globe couldn’t verify this thread’s working folder. Copy your text before closing.";

impl Target {
    fn current(&self) -> bool {
        self.thread.engine().caught_up()
            && !self.thread.moved_unheard()
            && self.thread.read_open(|thread| {
                thread.preparing().is_none() && thread.workspace().as_ref() == Some(&self.workspace)
            }) == Some(true)
    }
}

enum State {
    Opening(SharedString),
    // The editor owns the text. Comparing it with this snapshot also handles
    // Undo, including an undo while a save is in flight.
    Ready(Snapshot),
    Saving(Snapshot),
    Conflict {
        disk: Snapshot,
        other: Entity<EditorState>,
        first_line: Option<usize>,
        reveal: Option<usize>,
    },
    Failed {
        last: Option<Snapshot>,
        reason: String,
        /// A failed reread must not turn an unresolved conflict into a
        /// reviewed version when the same file becomes readable again.
        unreviewed: bool,
    },
}

impl State {
    fn needs_review(&self) -> bool {
        matches!(
            self,
            Self::Conflict { .. }
                | Self::Failed {
                    unreviewed: true,
                    ..
                }
        )
    }

    fn disk(&self) -> Option<&Snapshot> {
        match self {
            Self::Opening(_) => None,
            Self::Ready(disk) | Self::Saving(disk) | Self::Conflict { disk, .. } => Some(disk),
            Self::Failed { last, .. } => last.as_ref(),
        }
    }
}

/// Syntax styles depend on the filename and editor text alone. Both local and
/// server buffers cancel the previous scan whenever the user types.
pub(crate) struct Syntax {
    name: PathBuf,
    colours: TextDecorationCollection,
    task: Option<Task<()>>,
}

impl Syntax {
    /// Style a read-only comparison without keeping its editor alive.
    pub fn comparison<T: 'static>(
        name: PathBuf,
        editor: &Entity<EditorState>,
        cx: &mut Context<T>,
    ) {
        let text = editor.read(cx).text().clone();
        let other = editor.downgrade();
        cx.spawn(async move |_, cx| {
            let colours = cx
                .background_spawn(async move { Coloured::new(&name, &text.to_string()) })
                .await;
            let _ = other.update(cx, |editor, cx| {
                editor.create_decorations_collection(colours.styles(), cx);
            });
        })
        .detach();
    }

    pub fn new<T: 'static>(
        name: PathBuf,
        editor: &Entity<EditorState>,
        cx: &mut Context<T>,
    ) -> Self {
        let colours = editor.update(cx, |editor, cx| {
            editor.create_decorations_collection(vec![], cx)
        });
        let mut this = Self {
            name,
            colours,
            task: None,
        };
        this.refresh(editor, cx);
        this
    }

    pub fn refresh<T: 'static>(&mut self, editor: &Entity<EditorState>, cx: &mut Context<T>) {
        let name = self.name.clone();
        let text = editor.read(cx).text().clone();
        let colours = self.colours.clone();
        let editor = editor.downgrade();
        self.task = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let marks = cx
                .background_spawn(async move { Coloured::new(&name, &text.to_string()) })
                .await;
            cx.update(|cx| {
                if let Some(editor) = editor.upgrade()
                    && !editor.read(cx).is_composing()
                {
                    colours.set(marks.styles(), cx);
                }
            });
        }));
    }
}

pub(crate) struct Document {
    target: Target,
    focus: FocusHandle,
    editor: Entity<EditorState>,
    state: State,
    wrap: bool,
    confirm: Option<FocusHandle>,
    // Bind a press to both the text and the version being reviewed.
    edits: usize,
    version: usize,
    _need: Need,
    reading: Option<Task<()>>,
    syntax: Syntax,
}

impl Focusable for Document {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.confirm
            .clone()
            .unwrap_or_else(|| self.editor.focus_handle(cx))
    }
}

impl Document {
    pub(crate) fn new(
        thread: ThreadHandle,
        workspace: Workspace,
        edit: Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Edit {
            root,
            path,
            preview,
            line,
        } = edit;
        let wrap = path.extension().is_none_or(|ext| {
            matches!(
                ext.to_ascii_lowercase().to_str(),
                Some("adoc" | "markdown" | "md" | "org" | "rst" | "tex" | "txt")
            )
        });
        // Keep the text that was on screen if the file changed since preview.
        // It stays read-only until the first complete, eligible disk read.
        let editor = cx.new(|cx| {
            let text = preview.strip_prefix('\u{feff}').unwrap_or(&preview);
            let mut editor = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(wrap)
                .searchable(true)
                .placeholder("Empty file")
                .default_value(text.replace("\r\n", "\n"));
            let at = editor.text().line_start_offset(line.saturating_sub(1));
            editor.set_selected_range(at..at, cx);
            editor
        });
        editor.focus_handle(cx).focus(window, cx);
        let syntax = Syntax::new(path.clone(), &editor, cx);
        cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.edits += 1;
                if let State::Conflict {
                    first_line, reveal, ..
                } = &mut this.state
                {
                    *first_line = None;
                    *reveal = None;
                }
                this.syntax.refresh(&this.editor, cx);
                cx.notify();
            }
        })
        .detach();
        // Marked text changes before the editor emits a committed change.
        let mut composing = false;
        cx.observe(&editor, move |this, editor, cx| {
            let marked = editor.read(cx).is_composing();
            if composing != marked {
                composing = marked;
                this.version += 1;
                cx.notify();
            }
        })
        .detach();

        let folder = Folder::at(&root, cx);
        let need = folder.update(cx, |folder, cx| folder.need(cx));
        cx.subscribe_in(&folder, window, |this, _, Edited(paths), window, cx| {
            if paths
                .as_ref()
                .is_none_or(|paths| paths.contains(&this.target.path))
            {
                this.recheck(window, cx);
            }
        })
        .detach();
        // Removed files are absent from Edited, which lists existing paths.
        cx.observe_in(&folder, window, |this, folder, window, cx| {
            let folder = folder.read(cx);
            if folder.error.is_some()
                || folder
                    .listing
                    .as_ref()
                    .is_some_and(|list| list.paths.binary_search(&this.target.path).is_err())
            {
                this.recheck(window, cx);
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.recheck(window, cx);
            }
        })
        .detach();
        let mut this = Self {
            target: Target {
                thread,
                workspace,
                preview_root: root,
                path,
            },
            focus: cx.focus_handle(),
            editor,
            state: State::Opening(preview),
            wrap,
            confirm: None,
            edits: 0,
            version: 0,
            _need: need,
            reading: None,
            syntax,
        };
        if this.target.current() {
            this.recheck(window, cx);
        } else {
            this.fail(MOVED.into(), cx);
        }
        this
    }

    fn fail(&mut self, reason: String, cx: &mut Context<Self>) {
        self.state = State::Failed {
            last: self.state.disk().cloned(),
            reason,
            unreviewed: self.state.needs_review(),
        };
        self.version += 1;
        cx.notify();
    }

    fn recheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Successful saves trigger a fresh read. Leave errors, including recovery
        // paths from a failed exchange, visible until the user acts.
        if !matches!(self.state, State::Saving(_) | State::Failed { .. }) {
            self.read(window, cx);
        }
    }

    fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.target.clone();
        let preview = match &self.state {
            State::Opening(preview) => Some(preview.clone()),
            _ => None,
        };
        // Dropping the old task cancels its continuation, even if the disk
        // operation itself is already running.
        self.reading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if !target.current() {
                        return Err(MOVED.to_owned());
                    }
                    let disk = edit::read(&target.workspace, &target.preview_root, &target.path)?;
                    let same = preview.is_none_or(|shown| disk.matches_preview(&shown));
                    Ok((disk, same))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((disk, same)) => this.received(disk, same, window, cx),
                Err(reason) => this.fail(reason, cx),
            });
        }));
    }

    fn received(
        &mut self,
        disk: Snapshot,
        same_preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.target.current() {
            return self.fail(MOVED.into(), cx);
        }
        if let Some(old) = self.state.disk() {
            if !old.same_target(&disk) {
                return self.fail(
                    "The folder or Git checkout changed. Copy your text before closing.".into(),
                    cx,
                );
            }
            if old == &disk {
                if matches!(self.state, State::Failed { .. }) {
                    if self.state.needs_review() {
                        return self.compare(disk, window, cx);
                    }
                    self.state = State::Ready(disk);
                    self.version += 1;
                    cx.notify();
                }
                return;
            }
            // Only a pristine document follows external changes automatically.
            // Once someone has typed, even a just-saved version can be lost
            // if another writer replaces it before our watcher wakes up.
            let editor = self.editor.read(cx);
            if self.edits > 0
                || editor.is_composing()
                || editor.text() != old.text()
                || self.state.needs_review()
            {
                return self.compare(disk, window, cx);
            }
        } else if !same_preview {
            return self.compare(disk, window, cx);
        }
        if self.editor.read(cx).text() != disk.text() {
            self.editor.update(cx, |editor, cx| {
                let place = editor.scroll_offset();
                let caret = editor.selected_range().start;
                editor.set_value(disk.text().to_owned(), window, cx);
                let caret = caret.min(editor.text().len());
                editor.set_selected_range(caret..caret, cx);
                editor.set_scroll_offset(place, cx);
            });
            self.syntax.refresh(&self.editor, cx);
        }
        self.state = State::Ready(disk);
        self.version += 1;
        cx.notify();
    }

    fn compare(&mut self, disk: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let first = difference::first(self.editor.read(cx).text(), disk.text());
        let other = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(self.wrap)
                .searchable(true)
                .placeholder("Empty file")
                .default_value(disk.text().to_owned());
            editor.set_selection_focus(Some(self.focus.clone()), cx);
            if let Some(first) = &first {
                editor.set_selected_range_with_direction(first.disk.clone(), true, cx);
            }
            editor
        });
        Syntax::comparison(self.target.path.clone(), &other, cx);
        self.state = State::Conflict {
            disk,
            other,
            first_line: first.map(|change| change.line),
            reveal: None,
        };
        self.version += 1;
        cx.notify();
    }

    fn resolve(&mut self, use_disk: bool, window: &mut Window, cx: &mut Context<Self>) {
        let State::Conflict { disk, .. } = &self.state else {
            return;
        };
        if self.editor.read(cx).is_composing() {
            return;
        }
        if use_disk && self.editor.read(cx).text() != disk.text() {
            // Unlike set_value, replace_all lets Undo bring the draft back.
            self.editor.update(cx, |editor, cx| {
                editor.replace_all(disk.text().to_owned(), window, cx);
            });
        }
        // Keep mine only adopts the version the user saw. A later Save
        // compares it with the actual file again before it may write.
        self.state = State::Ready(disk.clone());
        self.version += 1;
        self.editor.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn dirty(&self, cx: &App) -> bool {
        let editor = self.editor.read(cx);
        editor.is_composing()
            || self
                .state
                .disk()
                .is_some_and(|disk| editor.text() != disk.text())
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Ready(base) = &self.state else {
            return;
        };
        if self.confirm.is_some() || self.editor.read(cx).is_composing() || !self.dirty(cx) {
            return;
        }
        self.reading = None;
        if !self.target.current() {
            return self.fail(MOVED.into(), cx);
        }
        let base = base.clone();
        let target = self.target.clone();
        let text = self.editor.read(cx).text().clone();
        self.state = State::Saving(base.clone());
        self.version += 1;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if !target.current() {
                        return Err(MOVED.to_owned());
                    }
                    base.save(&text.to_string(), || target.current())
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Saved::Written(written)) => {
                        this.state = State::Ready(written);
                        this.version += 1;
                        cx.notify();
                    }
                    Ok(Saved::Changed(disk)) => this.compare(disk, window, cx),
                    Err(reason) => return this.fail(reason, cx),
                }
                this.recheck(window, cx);
            });
        })
        .detach();
    }

    /// Quit and window close must not also close the view on a clean check.
    pub(crate) fn ask_to_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.confirm.is_some() || matches!(self.state, State::Saving(_)) {
            return true;
        }
        // A failed save or reread means we cannot assume a past version
        // still exists, even when the user has undone their latest change.
        let uncertain = self.edits > 0 && matches!(self.state, State::Failed { .. });
        if !uncertain && !self.dirty(cx) && !self.state.needs_review() {
            return false;
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.confirm = Some(focus);
        cx.notify();
        true
    }

    fn keep_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm = None;
        self.editor.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ask_to_close(window, cx) {
            cx.emit(Closed);
        }
    }
}

#[cfg(test)]
mod tests;
