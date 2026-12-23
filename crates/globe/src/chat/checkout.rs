//! The setup and review pages of a thread's folder.
use super::Chat;
use crate::review::{Closed, Review};
use globe_core::git::{self, Repository};
use gpui::{prelude::*, *};
use gpui_component::input::InputState;
use std::path::PathBuf;

mod view;

pub(super) enum Page {
    Chat,
    Loading(FocusHandle),
    Setup(Box<Setup>),
    Review(Entity<Review>),
}

pub(super) struct Setup {
    repo: Repository,
    base: Option<String>,
    pub name: Entity<InputState>,
}

impl Chat {
    /// Looks again when the user comes back, for a repository created meanwhile.
    pub(crate) fn look_for_repository(&mut self, cx: &mut Context<Self>) {
        if self.thread.look_for_repository() {
            cx.notify();
        }
    }

    pub fn working_directory(&self) -> PathBuf {
        self.thread.working_directory()
    }

    /// Closes what belongs to the folder the thread has left.
    pub(super) fn leave_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tools(window, cx);
        if let Page::Setup(form) = &self.page {
            let focused = form.name.focus_handle(cx).is_focused(window);
            self.page = Page::Chat;
            if focused {
                self.focus(window, cx);
            }
        }
    }

    fn open_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.thread.needs_worktree() || self.thread.busy() {
            return;
        }
        self.thread.clear_error();
        let loading = cx.focus_handle();
        loading.focus(window, cx);
        self.page = Page::Loading(loading.clone());
        cx.notify();
        let project = self.thread.record().project.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { git::discover(&project) })
                .await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |chat, cx| {
                    if !matches!(&chat.page, Page::Loading(active) if active == &loading) {
                        return;
                    }
                    let mut repo = match result {
                        Ok(Some(repo)) => repo,
                        result => {
                            chat.page = Page::Chat;
                            if loading.is_focused(window) {
                                chat.focus(window, cx);
                            }
                            chat.thread.fail_folder(
                                result
                                    .err()
                                    .unwrap_or_else(|| "No Git repository found.".into()),
                            );
                            return chat.follow_quiet(cx);
                        }
                    };
                    let name = cx.new(|cx| {
                        InputState::new(window, cx).default_value(chat.thread.default_branch())
                    });
                    if loading.is_focused(window) {
                        name.update(cx, |input, cx| input.select_all(window, cx));
                        name.focus_handle(cx).focus(window, cx);
                    }
                    let base = chat
                        .thread
                        .record()
                        .origin
                        .as_ref()
                        .and_then(|o| o.branch.as_ref())
                        .filter(|branch| repo.branches.contains(branch))
                        .cloned()
                        .or_else(|| repo.branch.clone());
                    if let Some(current) = &repo.branch {
                        repo.branches.retain(|branch| branch != current);
                    }
                    chat.page = Page::Setup(Box::new(Setup { repo, base, name }));
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn confirm_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Page::Setup(setup) = &self.page {
            let name = setup.name.read(cx).value().trim().to_owned();
            let _ = self.thread.create_worktree(name, setup.base.clone());
            self.follow(window, cx);
        }
    }

    pub(crate) fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread.busy() || self.thread.archived() {
            return;
        }
        let Some(target) = self.thread.target() else {
            return;
        };
        self.picker = None;
        let review = cx.new(|cx| Review::new(target, window, cx));
        cx.subscribe_in(&review, window, |this, _, _: &Closed, w, cx| {
            this.back_to_chat(w, cx)
        })
        .detach();
        self.page = Page::Review(review);
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn back_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread.preparing().is_some() {
            return;
        }
        if let Page::Review(review) = &self.page
            && review.read(cx).busy()
        {
            return;
        }
        self.page = Page::Chat;
        self.focus(window, cx);
        cx.notify();
    }
}
