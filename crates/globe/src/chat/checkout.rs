//! The setup and review pages of a thread's folder.
use super::{Chat, Tool, again::Published, tools::Opening, turn_map::TurnMap};
use crate::review::{Adding, Closed, Commented, OpenWorking, Quote, Renamed, Review};
use globe_core::git::{self, Repository, Workspace};
use globe_engine::thread::{Action, Done, Message, Thread, WorkspaceChoice};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState};
use std::path::PathBuf;

mod view;

pub(super) enum Page {
    Chat,
    Loading(FocusHandle),
    Setup(Box<Setup>),
    TurnMap(Box<TurnMap>),
}

pub(super) struct Setup {
    repo: Repository,
    base: Option<String>,
    pub name: Entity<InputState>,
    /// The field and submit button are disabled while Git creates the folder.
    focus: FocusHandle,
}

impl Chat {
    /// Looks again when the user comes back, for a repository created meanwhile.
    pub(crate) fn look_for_repository(&mut self, cx: &mut Context<Self>) {
        if self.thread.desk(Action::LookForRepository) == Ok(Done::Yes) {
            cx.notify();
        }
        // They may have merged something, or taken it out.
        let _ = self.thread.desk(Action::CountOutside);
        // The user may have edited the project meanwhile. What a thread did only
        // changes with a reply or in Changes.
        if self.shown.is_some()
            && (self.unsent()
                || self.can_undo_adding()
                || self
                    .thread
                    .read(|t| t.repository() && t.record().worktree().is_none()))
        {
            self.look_at_folders(cx);
        }
    }

    /// A chat that opened before there was a link got no answer then.
    pub(crate) fn link_made(&mut self, cx: &mut Context<Self>) {
        if self.shown.is_some() {
            self.invalidate_visuals(cx);
            self.look_for_repository(cx);
        }
    }

    pub fn working_directory(&self) -> PathBuf {
        self.thread.read(Thread::working_directory)
    }

    /// The branch of the checkout on screen, or the base before making a new worktree.
    pub(crate) fn checkout_branch(&self) -> Option<String> {
        self.thread.read(|thread| {
            if thread.record().worktree().is_some() {
                thread.branch_name().map(str::to_owned)
            } else {
                thread
                    .record()
                    .worktree_base()
                    .or_else(|| self.base_now())
                    .map(str::to_owned)
            }
        })
    }

    pub(crate) fn workspace_locked(&self, cx: &App) -> Option<&'static str> {
        if self.tools.at_work(cx) {
            Some("End open terminal sessions and finish Run commands or edits before switching.")
        } else if let Some(reason) = self.pending_tool_edit(cx) {
            Some(reason)
        } else if self.comments.count > 0 {
            Some(
                "In Changes, add your review comments to the message or clear them before switching.",
            )
        } else if self
            .tools
            .review
            .as_ref()
            .is_some_and(|review| review.read(cx).has_commit_message(cx))
        {
            Some("Finish or clear the commit message in Changes before switching.")
        } else if self.pictures.sending() || self.thread.read(Thread::at_work) || self.branching {
            Some("Wait for the thread to finish.")
        } else if self.rename.is_some() || self.picker.is_some() || self.bringing() {
            Some("Return to the composer to change the workspace.")
        } else {
            None
        }
    }

    pub(crate) fn can_toggle_workspace(&self, cx: &App) -> bool {
        matches!(self.page, Page::Chat)
            && !self.is_side_chat()
            && self.run_models.is_empty()
            && self.thread.read(|t| {
                t.repository()
                    && t.record().unsent()
                    && t.record().worktree().is_none()
                    && t.comparison_pin().is_none()
            })
            && !self.in_scratch(cx)
            && self.workspace_locked(cx).is_none()
    }

    pub(crate) fn start_workspace(&mut self, choice: WorkspaceChoice, cx: &mut Context<Self>) {
        if self.untouched()
            && self.workspace_locked(cx).is_none()
            && self.thread.desk(Action::StartWorkspace(choice)) == Ok(Done::Yes)
        {
            self.follow_quiet(cx);
        }
    }

    pub(crate) fn toggle_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = match self.thread.read(Thread::workspace_choice) {
            WorkspaceChoice::Project => WorkspaceChoice::NewWorktree,
            WorkspaceChoice::NewWorktree => WorkspaceChoice::Project,
        };
        self.choose_workspace(choice, window, cx);
    }

    fn choose_workspace(
        &mut self,
        choice: WorkspaceChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_toggle_workspace(cx) {
            return;
        }
        if self.thread.desk(Action::SetWorkspace(choice)) == Ok(Done::Yes) {
            self.opening = None;
            self.close_tools(window, cx);
            self.hear(window, cx);
            self.focus_draft(window, cx);
            cx.notify();
        }
    }

    /// Closes what belongs to the folder the thread has left.
    pub(super) fn leave_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tools(window, cx);
        if matches!(self.page, Page::TurnMap(_)) {
            self.close_turn_map(window, cx);
        }
        if let Page::Setup(form) = &self.page {
            let focused = form.focus.contains_focused(window, cx)
                || form.name.focus_handle(cx).is_focused(window);
            self.page = Page::Chat;
            self.hold();
            if focused {
                self.focus(window, cx);
            }
        }
    }

    fn open_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace_locked(cx).is_some() || !self.thread.read(Thread::needs_worktree) {
            return;
        }
        let _ = self.thread.desk(Action::ClearError);
        let loading = cx.focus_handle();
        loading.focus(window, cx);
        self.page = Page::Loading(loading.clone());
        self.hold();
        cx.notify();
        let project = self.thread.read(|thread| thread.record().project.clone());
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
                            chat.hold();
                            if loading.is_focused(window) {
                                chat.focus(window, cx);
                            }
                            let why = result
                                .err()
                                .unwrap_or_else(|| "No Git repository found.".into());
                            let _ = chat.thread.desk(Action::FailFolder(why));
                            return chat.follow_quiet(cx);
                        }
                    };
                    let name = cx.new(|cx| {
                        let branch = chat.thread.read(Thread::default_branch);
                        InputState::new(window, cx).default_value(branch)
                    });
                    // The Create button acts on the branch name and base shown at mouse down.
                    cx.subscribe(&name, |_, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            cx.notify();
                        }
                    })
                    .detach();
                    if loading.is_focused(window) {
                        name.update(cx, |input, cx| input.select_all(window, cx));
                        name.focus_handle(cx).focus(window, cx);
                    }
                    let base = chat
                        .thread
                        .read(|thread| {
                            let origin = thread.record().origin.as_ref();
                            origin.and_then(|origin| origin.branch.clone())
                        })
                        .filter(|branch| repo.branches.contains(branch))
                        .or_else(|| repo.branch.clone());
                    if let Some(current) = &repo.branch {
                        repo.branches.retain(|branch| branch != current);
                    }
                    chat.page = Page::Setup(Box::new(Setup {
                        repo,
                        base,
                        name,
                        focus: cx.focus_handle(),
                    }));
                    chat.hold();
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn confirm_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Page::Setup(setup) = &self.page {
            if self.thread.preparing().is_some() {
                return;
            }
            let name = setup.name.read(cx).value().trim().to_owned();
            let base = setup.base.clone();
            let create = Action::CreateWorktree { branch: name, base };
            if self.thread.desk(create) == Ok(Done::Yes) {
                setup.focus.focus(window, cx);
            }
            self.hear(window, cx);
        }
    }

    /// Opens Changes once the folder is checked, so that a deleted one is said,
    /// and can be mended, in the chat.
    pub(crate) fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_tool(cx) {
            return;
        }
        if self.reviewing(cx) {
            return self.back_to_chat(window, cx);
        }
        if let Some(review) = &self.tools.review
            && let place @ Workspace::Repository(_) = review.read(cx).workspace()
        {
            let _ = self.review_repository(place.clone(), window, cx);
            return;
        }
        let ready = |t: &Thread| !t.busy() && t.reviewable();
        if self.thread.read(ready) && matches!(self.page, Page::Chat) && !self.bringing() {
            self.picker = None;
            self.hold();
            self.open(Opening::Changes(None), window, cx);
        }
    }

    pub(crate) fn review_repository(
        &mut self,
        workspace: Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        self.repository_ready(cx)?;
        self.show_checkout_review(workspace, None, window, cx)
    }

    pub(super) fn show_review(
        &mut self,
        turn: Option<globe_engine::thread::TurnChanges>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.thread.read(Thread::workspace) else {
            return;
        };
        if let Err(reason) = self.show_checkout_review(place, turn, window, cx) {
            let _ = self.thread.desk(Action::Report(reason.into()));
            cx.notify();
        }
    }

    fn show_checkout_review(
        &mut self,
        place: Workspace,
        turn: Option<globe_engine::thread::TurnChanges>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let scoped = matches!(place, Workspace::Repository(_));
        if let Some(review) = &self.tools.review {
            let previous = review.read(cx);
            if previous.workspace() != &place
                && (scoped || matches!(previous.workspace(), Workspace::Repository(_)))
            {
                if previous.busy() || previous.has_commit_message(cx) || self.comments.count != 0 {
                    return Err(
                        "Finish the current review or clear its commit message and comments before changing repositories.",
                    );
                }
                self.tools.review = None;
            }
        }
        let adds = !scoped && self.can_bring();
        match &self.tools.review {
            Some(review) => {
                review.update(cx, |review, cx| {
                    review.adds = adds;
                    review.reopen(place, turn, window, cx);
                });
            }
            None => {
                let review = cx.new(|cx| {
                    let mut review =
                        Review::new(place, Some(self.thread.clone()), turn, window, cx);
                    review.adds = adds;
                    review
                });
                Self::subscribe_here(cx, &review, window, |this, _, _: &Closed, w, cx| {
                    this.back_to_chat(w, cx)
                })
                .detach();
                Self::subscribe_here(cx, &review, window, |this, _, _: &Adding, w, cx| {
                    this.ask_to_bring(w, cx)
                })
                .detach();
                Self::subscribe_here(
                    cx,
                    &review,
                    window,
                    |this, source, event: &OpenWorking, w, cx| {
                        if this.tools.active == Some(Tool::Diff)
                            && this.tools.review.as_ref() == Some(source)
                            && event.current(source.read(cx))
                            && let Ok((_, place)) = this.edit_workspace()
                        {
                            let path = if place == event.workspace {
                                event.file.path.clone()
                            } else if matches!(event.workspace, Workspace::Repository(_))
                                && let Ok(relative) =
                                    event.workspace.path().strip_prefix(place.path())
                            {
                                relative.join(&event.file.path)
                            } else {
                                return;
                            };
                            this.open_file(path, event.file.line, w, cx);
                        }
                    },
                )
                .detach();
                Self::subscribe_here(cx, &review, window, |this, source, event: &Quote, w, cx| {
                    // What the user adds is about all of them, below an empty line.
                    let text = source.read(cx).with_repository(&event.0);
                    this.quote(&format!("{text}\n"), w, cx)
                })
                .detach();
                cx.subscribe(&review, |this, source, all: &Commented, cx| {
                    this.comments = all.clone();
                    this.comments.text = source.read(cx).with_repository(&all.text);
                })
                .detach();
                cx.subscribe(&review, |this, _, _: &Renamed, _| {
                    let _ = this.thread.desk(Action::LookForRepository);
                })
                .detach();
                self.tools.review = Some(review);
            }
        }
        self.tools.activate(Tool::Diff);
        self.hold();
        self.focus(window, cx);
        cx.notify();
        Ok(())
    }

    /// The comments in Changes go with that page. The next Globe finds them in the draft.
    pub(crate) fn keep_comments(&mut self) {
        let comments = std::mem::take(&mut self.comments).text;
        if !comments.is_empty() {
            let record = self.thread.record();
            let text = match record.draft.trim_end() {
                "" => comments,
                draft => format!("{draft}\n\n{comments}"),
            };
            let pictures = record.draft_pictures.clone();
            let _ = self
                .thread
                .desk(Action::KeepDraft(Message { text, pictures }));
        }
    }

    #[cfg(test)]
    pub(crate) fn say_about_changes(&mut self, text: &str) {
        self.comments = Commented {
            count: 1,
            text: text.into(),
        };
    }

    /// How many comments in Changes the agent hasn't got yet.
    pub(super) fn comments_left(&self) -> Option<String> {
        let count = self.comments.count;
        (count > 0).then(|| crate::review::comments::comments(count))
    }

    pub(super) fn cite(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.page, Page::Chat) || self.picker.is_some() || self.bringing() {
            return;
        }
        if self.thread.request_id().is_some() {
            let _ = self.thread.desk(Action::Report(
                "Answer the request before quoting a reply.".into(),
            ));
            cx.notify();
            return;
        }
        let source = globe_core::readable::visible(text);
        let quote = format!("> {}", source.trim().replace('\n', "\n> "));
        let draft = self.draft_value(cx);
        if draft.len() + quote.len() + 3 > 64 << 10
            || draft.lines().count() + quote.lines().count() + 2 > 1_000
        {
            let _ = self.thread.desk(Action::Report(
                "Select a shorter passage to cite in the draft.".into(),
            ));
            cx.notify();
            return;
        }
        self.quote(&quote, window, cx);
    }

    /// Puts what was said about the changes into the message, on lines of its own.
    pub(super) fn quote(&mut self, quote: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.draft(window, cx).update(cx, |draft, cx| {
            let value = draft.value();
            let gap = match value.as_ref() {
                "" => "",
                text if text.ends_with('\n') => "\n",
                _ => "\n\n",
            };
            // The caret can be in the middle of a sentence.
            let end = value.len();
            draft.set_selected_range(end..end, cx);
            draft.insert(format!("{gap}{quote}\n"), window, cx);
        });
        self.back_to_chat(window, cx);
    }

    /// Whether Changes is open and may be left for something else.
    pub(crate) fn reviewing(&self, cx: &App) -> bool {
        self.tools.active == Some(Tool::Diff)
            && self
                .tools
                .review
                .as_ref()
                .is_some_and(|review| !review.read(cx).busy())
    }

    pub(super) fn back_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread.preparing().is_some() {
            return;
        }
        if self.tools.active == Some(Tool::Diff) {
            if !self.reviewing(cx) {
                return;
            }
            self.leave_review(window, cx);
        }
        self.page = Page::Chat;
        self.hold();
        self.look_at_folders(cx);
        cx.emit(Published);
        self.focus(window, cx);
        cx.notify();
    }
}
