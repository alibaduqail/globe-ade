//! A server draft outlives its browser. Never follow a thread to a new checkout
//! or resend a write when the connection comes back.
mod view;

use super::{Server, Target};
use crate::document::{Syntax, difference};
use gpui::{prelude::*, *};
use gpui_component::input::{EditorState, InputEvent};
use std::sync::Arc;
use t3_client::{Checkout, Command, Error, FileRequest, FileSave, Files, Read};

#[derive(Clone)]
pub(super) struct Version {
    pub(super) files: Arc<Files>,
    text: SharedString,
}

impl Version {
    pub(super) fn from_read(files: &Arc<Files>, read: &Read) -> Option<Self> {
        let (Files::Text(file), Read::Open(path)) = (&**files, read) else {
            return None;
        };
        if &file.path != path {
            return None;
        }
        Some(Self {
            text: file.edit_text()?.into(),
            files: files.clone(),
        })
    }
}

enum State {
    Ready,
    Invalid(Error),
    Saving(FileSave, String),
    Blocked(Error),
    Reading,
    Review(Version, Entity<EditorState>),
}

pub(super) struct Document {
    environment: String,
    target: FileRequest,
    base: Version,
    input: Entity<EditorState>,
    syntax: Syntax,
    state: State,
    revision: usize,
    confirm: Option<FocusHandle>,
}

impl Document {
    fn input(
        text: SharedString,
        window: &mut Window,
        cx: &mut Context<Server>,
    ) -> Entity<EditorState> {
        cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(true)
                .searchable(true)
                .placeholder("Empty file")
                .default_value(text)
        })
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.confirm
            .clone()
            .unwrap_or_else(|| self.input.focus_handle(cx))
            .focus(window, cx);
    }

    fn change(&mut self, next: State) {
        self.state = next;
        self.revision += 1;
    }

    fn dirty(&self, cx: &App) -> bool {
        let input = self.input.read(cx);
        input.is_composing() || input.text() != self.base.text.as_str()
    }

    fn can_save(&self, cx: &App) -> bool {
        matches!(self.state, State::Ready)
            && self.confirm.is_none()
            && !self.input.read(cx).is_composing()
            && self.dirty(cx)
    }

    fn check(&self, server: &Server) -> Result<(), Error> {
        if server.link.is_none() || server.reconnecting {
            return Err(Error::Closed);
        }
        let config = server.config.as_ref().ok_or(Error::Closed)?;
        if config.environment_id != self.environment {
            return Err(Error::EnvironmentChanged);
        }
        if !config.can_read_files || !config.can_write_files {
            return Err(Error::PermissionDenied);
        }
        if !matches!(&server.selected, Some(Target::Thread(id)) if *id == self.target.checkout.thread_id)
            || server.checkout().as_ref() != Some(&self.target.checkout)
        {
            return Err(Error::StaleSelection);
        }
        Ok(())
    }
}

impl Server {
    #[cfg(test)]
    pub(super) fn edited_text(&self, cx: &App) -> Option<String> {
        self.editor
            .as_ref()
            .map(|e| e.input.read(cx).text().to_string())
    }

    #[cfg(test)]
    pub(super) fn file_clean(&self, cx: &App) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|e| matches!(e.state, State::Ready) && !e.dirty(cx))
    }

    pub(super) fn can_edit_files(&self) -> bool {
        self.link.is_some()
            && !self.reconnecting
            && self
                .config
                .as_ref()
                .is_some_and(|c| c.can_read_files && c.can_write_files)
    }

    pub(super) fn start_edit(
        &mut self,
        checkout: Checkout,
        base: Version,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(config), Files::Text(file)) = (&self.config, &*base.files) else {
            return;
        };
        if self.editor.is_some()
            || self.confirming_disconnect
            || self.choosing_project
            || !self.can_edit_files()
            || self.checkout().as_ref() != Some(&checkout)
            || !matches!(&self.selected, Some(Target::Thread(id)) if *id == checkout.thread_id)
        {
            return;
        }
        let input = Document::input(base.text.clone(), window, cx);
        input.focus_handle(cx).focus(window, cx);
        let name = file.path.rsplit('/').next().unwrap_or_default();
        let syntax = Syntax::new(name.into(), &input, cx);
        cx.subscribe(&input, |s, field, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(editor) = &mut s.editor
                && editor.input == field
            {
                editor.syntax.refresh(&editor.input, cx);
                if matches!(editor.state, State::Invalid(_)) {
                    editor.state = State::Ready;
                }
                editor.revision += 1;
                cx.notify();
            }
        })
        .detach();
        let mut composing = false;
        cx.observe(&input, move |s, field, cx| {
            let marked = field.read(cx).is_composing();
            if composing != marked
                && let Some(editor) = &mut s.editor
                && editor.input == field
            {
                composing = marked;
                editor.revision += 1;
                cx.notify();
            }
        })
        .detach();
        self.editor = Some(Document {
            environment: config.environment_id.clone(),
            target: FileRequest {
                checkout,
                operation: Read::Open(file.path.clone()),
            },
            base,
            input,
            syntax,
            state: State::Ready,
            revision: 0,
            confirm: None,
        });
        cx.notify();
    }

    pub(super) fn check_editor(&mut self) {
        if let Some(editor) = &self.editor
            && let Err(error) = editor.check(self)
            && !matches!(editor.state, State::Blocked(reason) if reason == error)
            && let Some(editor) = &mut self.editor
        {
            editor.change(State::Blocked(error));
        }
    }

    fn save_file(&mut self, cx: &mut Context<Self>) {
        self.check_editor();
        let (Some(editor), Some(link)) = (&mut self.editor, &self.link) else {
            return;
        };
        if !editor.can_save(cx) {
            return;
        }
        let Files::Text(preview) = &*editor.base.files else {
            return;
        };
        let text = editor.input.read(cx).text().to_string();
        let state = match FileSave::new(&editor.target.checkout, preview, &text) {
            Err(error) => State::Invalid(error),
            Ok(request) => match link.client.send(Command::SaveFile(request.clone())) {
                Ok(()) => State::Saving(request, text),
                Err(error) => State::Blocked(error),
            },
        };
        editor.change(state);
        cx.notify();
    }

    pub(super) fn file_saved(&mut self, request: FileSave, result: Result<Arc<Files>, Error>) {
        self.check_editor();
        let Some(editor) = &mut self.editor else {
            return;
        };
        let State::Saving(sent, text) = &editor.state else {
            return;
        };
        if *sent != request {
            return;
        }
        match result.and_then(|files| {
            Version::from_read(&files, &editor.target.operation)
                .filter(|version| version.text.as_str() == text)
                .ok_or(Error::Protocol)
        }) {
            Ok(version) => {
                // Acknowledgement moves the baseline, never the caret or the draft.
                editor.base = version;
                editor.change(State::Ready);
            }
            Err(error) => editor.change(State::Blocked(error)),
        }
    }

    fn read_latest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        if editor.confirm.is_some()
            || !matches!(editor.state, State::Blocked(_))
            || editor.check(self).is_err()
        {
            return;
        }
        if let (Some(editor), Some(link)) = (&mut self.editor, &self.link) {
            editor.focus(window, cx);
            editor.change(
                match link.client.send(Command::Files(editor.target.clone())) {
                    Ok(()) => State::Reading,
                    Err(error) => State::Blocked(error),
                },
            );
            cx.notify();
        }
    }

    pub(super) fn received_latest(
        &mut self,
        request: FileRequest,
        result: Result<Arc<Files>, Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.check_editor();
        let Some(editor) = &mut self.editor else {
            return;
        };
        if !matches!(editor.state, State::Reading) || request != editor.target {
            return;
        }
        editor.change(
            match result.and_then(|files| {
                Version::from_read(&files, &request.operation).ok_or(Error::InvalidFile)
            }) {
                Ok(latest) => {
                    let other = Document::input(latest.text.clone(), window, cx);
                    if let Read::Open(path) = &request.operation {
                        let name = path.rsplit('/').next().unwrap_or_default();
                        Syntax::comparison(name.into(), &other, cx);
                    }
                    let focus = editor.input.focus_handle(cx);
                    other.update(cx, |input, cx| input.set_selection_focus(Some(focus), cx));
                    State::Review(latest, other)
                }
                Err(error) => State::Blocked(error),
            },
        );
    }

    fn first_difference(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor
            && let State::Review(latest, other) = &editor.state
            && editor.confirm.is_none()
            && !editor.input.read(cx).is_composing()
            && let Some(change) = difference::first(editor.input.read(cx).text(), &latest.text)
        {
            change.select(&editor.input, other, window, cx);
            cx.notify();
        }
    }

    fn resolve_file(&mut self, use_server: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.check_editor();
        let Some(editor) = &mut self.editor else {
            return;
        };
        let State::Review(latest, _) = &editor.state else {
            return;
        };
        if editor.confirm.is_some() || editor.input.read(cx).is_composing() {
            return;
        }
        if use_server && editor.input.read(cx).text() != latest.text.as_str() {
            editor.input.update(cx, |input, cx| {
                input.replace_all(latest.text.to_string(), window, cx);
            });
        }
        editor.base = latest.clone();
        editor.change(State::Ready);
        editor.focus(window, cx);
        cx.notify();
    }

    pub(in crate::shell) fn ask_file_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editor) = &mut self.editor else {
            return false;
        };
        if !editor.dirty(cx)
            && matches!(editor.state, State::Ready | State::Invalid(_))
            && editor.confirm.is_none()
        {
            return false;
        }
        if self.reconnecting {
            self.link = None;
            self.reconnecting = false;
            self.credential = Self::password(window, cx);
        }
        if !matches!(editor.state, State::Saving(..)) {
            editor.confirm.get_or_insert_with(|| cx.focus_handle());
        }
        editor.focus(window, cx);
        window.activate_window();
        cx.notify();
        true
    }

    fn keep_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            editor.confirm = None;
            editor.focus(window, cx);
            cx.notify();
        }
    }

    fn reconnect_editor(&mut self, reconnect: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_none() || self.reconnecting == reconnect {
            return;
        }
        if reconnect {
            if self.link.is_some() {
                return;
            }
            self.retry = Default::default();
            self.problem = None;
        } else {
            self.link = None;
            self.credential = Self::password(window, cx);
        }
        self.reconnecting = reconnect;
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn finish_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.ask_file_close(window, cx) {
            return false;
        }
        self.close_edit(window, cx);
        true
    }

    fn close_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.take() else {
            return;
        };
        let version = match editor.state {
            State::Ready | State::Invalid(_) => Some(editor.base),
            State::Review(latest, _) => Some(latest),
            _ => None,
        };
        self.return_to_files(version, window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
