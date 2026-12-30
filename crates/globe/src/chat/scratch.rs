//! A draft in the welcome folder follows the first project the user opens.
//! Explicit scratch threads keep their own folder and draft.
use super::Chat;
use crate::{press::Fixed, ui::button};
use gpui::{prelude::*, *};
use std::path::{Path, PathBuf};

/// The folders Globe makes for someone who has not chosen a project.
#[derive(Clone)]
pub(crate) struct Scratch {
    pub root: PathBuf,
    pub welcome: [PathBuf; 2],
}
impl Global for Scratch {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Project,
    Welcome,
    Scratch,
}

impl Origin {
    pub fn of(folder: &Path, cx: &App) -> Self {
        cx.try_global::<Scratch>()
            .map_or(Self::Project, |s| s.origin(folder))
    }
}

impl Scratch {
    pub fn origin(&self, folder: &Path) -> Origin {
        if folder.parent() == Some(self.root.as_path()) {
            Origin::Scratch
        } else if self.welcome.iter().any(|p| p == folder) {
            Origin::Welcome
        } else {
            Origin::Project
        }
    }
}

/// The user wants to open a project, which the shell does.
pub(crate) struct OpenProject;
impl EventEmitter<OpenProject> for Chat {}

/// The user has no project yet, and wants to start one.
pub(crate) struct StartProject;
impl EventEmitter<StartProject> for Chat {}

/// Something in this chat needs the page where agents are installed and signed in.
pub(crate) struct OpenAccounts;
impl EventEmitter<OpenAccounts> for Chat {}

impl Chat {
    pub(super) fn in_scratch(&self, cx: &App) -> bool {
        Origin::of(&self.working_directory(), cx) != Origin::Project
    }

    pub(super) fn open_project_button(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .gap(px(8.))
            .child(
                button("scratch-open", "Open a project folder…")
                    .main()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenProject))),
            )
            .child(
                button("scratch-new", "New project…")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(StartProject))),
            )
    }

    /// Gives up what was typed here before there was a project to say it in.
    pub(crate) fn take_scratch_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.draft_value(cx);
        if Origin::of(&self.working_directory(), cx) != Origin::Welcome
            || !self.unsent()
            || text.trim().is_empty()
        {
            return None;
        }
        self.draft(window, cx);
        self.clear_draft(window, cx);
        Some(text.into())
    }

    pub(crate) fn give_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.draft(window, cx);
        draft.update(cx, |draft, cx| {
            draft.set_value(text.to_owned(), window, cx);
            draft.set_selected_range(text.len()..text.len(), cx);
        });
        // That emits no change event.
        self.keep_draft(cx);
    }
}
