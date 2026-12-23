use super::{Changed, Chat, Intent, Record};
use crate::{
    review::{Closed, Review},
    work::{self, Part},
};
use globe_core::git::{self, Repository, Target, Workspace, Worktree};
use gpui::{prelude::*, *};
use gpui_component::input::InputState;
use std::path::PathBuf;

mod view;

pub(super) struct Checkout {
    pub page: Page,
    pub preparing: Option<Preparation>,
    pub repository: bool,
}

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

pub(super) enum Preparation {
    Creating(Option<Intent>),
    Checking(Option<Intent>),
}

impl Preparation {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Creating(None) | Self::Checking(None) => "Finishing setup…",
            Self::Creating(_) => "Creating worktree…",
            Self::Checking(_) => "Checking worktree…",
        }
    }

    pub fn cancel_prompt(&mut self) {
        match self {
            Self::Creating(prompt) | Self::Checking(prompt) => *prompt = None,
        }
    }
}

impl Checkout {
    pub fn new(record: &Record) -> Self {
        Self {
            page: Page::Chat,
            preparing: None,
            repository: record.worktree().is_some(),
        }
    }

    /// Checks each parent folder on disk, so only a chat on screen does it.
    pub fn find_repository(&mut self, record: &Record) {
        self.repository = self.repository || in_repository(record);
    }
}

/// Asks the disk about each parent folder. Drawing reads [`Checkout::repository`].
#[expect(clippy::disallowed_methods, reason = "the cost tests count the calls")]
fn in_repository(record: &Record) -> bool {
    work::drew(Part::DiskLookup);
    git::checkout_root(&record.project).is_some()
}

impl Chat {
    pub(super) fn default_branch(&self) -> String {
        format!("globe/{}", &self.record.id[..8])
    }

    /// Looks again when the user comes back, for a repository created meanwhile.
    pub(crate) fn look_for_repository(&mut self, cx: &mut Context<Self>) {
        if !self.checkout.repository {
            self.checkout.find_repository(&self.record);
            if self.checkout.repository {
                cx.notify();
            }
        }
    }

    /// Checks the disk, so that a repository created a moment ago counts. Don't
    /// call it to draw.
    pub(super) fn needs_worktree(&self) -> bool {
        self.can_branch() && (self.checkout.repository || in_repository(&self.record))
    }

    /// Whether the thread may still move to its own worktree, if it is in Git.
    pub(super) fn can_branch(&self) -> bool {
        (self.record.session.turns().is_empty()
            || self.record.origin.as_ref().is_some_and(|origin| {
                self.record
                    .sources
                    .last_key_value()
                    .is_some_and(|(i, _)| *i < origin.turns)
                    && self.record.resume(self.choice()).is_none()
            }))
            && self.record.worktree().is_none()
    }

    pub(super) fn target(&self) -> Option<Target> {
        Some(Target {
            root: self.archive.as_ref()?.worktree_root(&self.record),
            project: self.record.project.clone(),
            tree: self.record.worktree()?.clone(),
        })
    }

    /// Nothing when the thread has a worktree that Globe cannot locate. It must
    /// not fall back to the project folder.
    pub(super) fn workspace(&self) -> Option<Workspace> {
        match self.target() {
            Some(target) => Some(Workspace::Worktree(target)),
            None if self.record.worktree().is_some() => None,
            None => Some(Workspace::Project(self.record.project.clone())),
        }
    }

    pub fn working_directory(&self) -> PathBuf {
        self.workspace()
            .map_or_else(|| self.record.project.clone(), |place| place.path())
    }

    pub(super) fn branch_name(&self) -> Option<&str> {
        self.record.worktree().map(|tree| tree.branch.as_str())
    }

    pub(super) fn checkout_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.pause_queue();
        self.error = Some(message);
        cx.emit(Changed);
        cx.notify();
    }

    /// The only way a chat changes folder. Its tools and agent keep the folder
    /// they started in, so none of them may outlive the move.
    fn move_to(&mut self, tree: Worktree, window: &mut Window, cx: &mut Context<Self>) {
        self.record = self.record.clone().in_worktree(tree);
        self.checkout.repository = true;
        self.agent = None;
        self.close_tools(window, cx);
    }

    pub(super) fn create_checkout(
        &mut self,
        branch: String,
        base: Option<String>,
        prompt: Option<Intent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.archived() || self.busy() || !self.needs_worktree() {
            return;
        }
        let Some(archive) = &self.archive else {
            self.checkout_error(
                "Globe storage is unavailable. Cannot create a worktree.".into(),
                cx,
            );
            return;
        };
        self.error = None;
        self.checkout.preparing = Some(Preparation::Creating(prompt));
        let reply = archive.create(&self.record, branch, base);
        cx.emit(Changed);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = reply
                .recv()
                .await
                .unwrap_or_else(|_| Err("Worktree setup stopped.".into()));
            let _ = cx.update(|window, cx| {
                this.update(cx, |chat, cx| {
                    let Some(Preparation::Creating(prompt)) = chat.checkout.preparing.take() else {
                        return;
                    };
                    let created = match result {
                        Ok(created) => created,
                        Err(error) => return chat.checkout_error(error, cx),
                    };
                    chat.move_to(created.tree, window, cx);
                    if let Page::Setup(form) = &chat.checkout.page {
                        let focused = form.name.focus_handle(cx).is_focused(window);
                        chat.checkout.page = Page::Chat;
                        if focused {
                            chat.focus(window, cx);
                        }
                    }
                    chat.save_error = created.save_error.is_some();
                    if let Some(error) = created.save_error {
                        chat.checkout_error(error, cx);
                    } else if let Some(prompt) = prompt {
                        chat.check_workspace(prompt, window, cx);
                    }
                    cx.emit(Changed);
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(super) fn check_workspace(
        &mut self,
        prompt: Intent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            self.checkout_error("Cannot locate this thread’s worktree.".into(), cx);
            return;
        };
        if self.save_error {
            self.checkout_error(
                "Save this thread before continuing in its worktree.".into(),
                cx,
            );
            return;
        }
        self.checkout.preparing = Some(Preparation::Checking(Some(prompt)));
        cx.emit(Changed);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { workspace.check() }).await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |chat, cx| {
                    let Some(Preparation::Checking(prompt)) = chat.checkout.preparing.take() else {
                        return;
                    };
                    match (result, prompt) {
                        (Ok(cwd), Some(text)) => chat.ready(cwd, text, window, cx),
                        (Err(error), _) => {
                            if !chat.busy() {
                                chat.agent = None;
                            }
                            chat.checkout_error(
                                format!("Couldn’t verify the worktree. {error}"),
                                cx,
                            );
                        }
                        _ => {}
                    }
                    cx.emit(Changed);
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn open_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.needs_worktree() || self.busy() {
            return;
        }
        self.error = None;
        let loading = cx.focus_handle();
        loading.focus(window, cx);
        self.checkout.page = Page::Loading(loading.clone());
        cx.notify();
        let project = self.record.project.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { git::discover(&project) })
                .await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |chat, cx| {
                    if !matches!(&chat.checkout.page, Page::Loading(active) if active == &loading) {
                        return;
                    }
                    let mut repo = match result {
                        Ok(Some(repo)) => repo,
                        result => {
                            chat.checkout.page = Page::Chat;
                            if loading.is_focused(window) {
                                chat.focus(window, cx);
                            }
                            return chat.checkout_error(
                                result
                                    .err()
                                    .unwrap_or_else(|| "No Git repository found.".into()),
                                cx,
                            );
                        }
                    };
                    let name = cx
                        .new(|cx| InputState::new(window, cx).default_value(chat.default_branch()));
                    if loading.is_focused(window) {
                        name.update(cx, |input, cx| input.select_all(window, cx));
                        name.focus_handle(cx).focus(window, cx);
                    }
                    let base = chat
                        .record
                        .origin
                        .as_ref()
                        .and_then(|o| o.branch.as_ref())
                        .filter(|branch| repo.branches.contains(branch))
                        .cloned()
                        .or_else(|| repo.branch.clone());
                    if let Some(current) = &repo.branch {
                        repo.branches.retain(|branch| branch != current);
                    }
                    chat.checkout.page = Page::Setup(Box::new(Setup { repo, base, name }));
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn confirm_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Page::Setup(setup) = &self.checkout.page {
            let name = setup.name.read(cx).value().trim().to_owned();
            self.create_checkout(name, setup.base.clone(), None, window, cx);
        }
    }

    pub(crate) fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.archived() {
            return;
        }
        let Some(target) = self.target() else { return };
        self.picker = None;
        let review = cx.new(|cx| Review::new(target, window, cx));
        cx.subscribe_in(&review, window, |this, _, _: &Closed, w, cx| {
            this.back_to_chat(w, cx)
        })
        .detach();
        self.checkout.page = Page::Review(review);
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn back_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checkout.preparing.is_some() {
            return;
        }
        if let Page::Review(review) = &self.checkout.page
            && review.read(cx).busy()
        {
            return;
        }
        self.checkout.page = Page::Chat;
        self.focus(window, cx);
        cx.notify();
    }
}
