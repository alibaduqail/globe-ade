//! The setup and review pages of a thread's folder.
use super::{Chat, again::Published, tools::Opening};
use crate::review::{Adding, Closed, Commented, Quote, Renamed, Review, Source};
use globe_core::git::{self, Repository};
use globe_engine::thread::{Action, Done, Message, Thread};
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
        if self.thread.desk(Action::LookForRepository) == Ok(Done::Yes) {
            cx.emit(super::threads::FoundRepository);
            cx.notify();
        }
        // They may have merged something, or taken it out.
        let _ = self.thread.desk(Action::CountOutside);
        // The user may have edited the project meanwhile. What a thread did only
        // changes with a reply or in Changes.
        if self.shown.is_some() && (self.unsent() || self.can_undo_adding()) {
            self.look_at_folders(cx);
        }
    }

    /// A chat that opened before there was a link got no answer then.
    pub(crate) fn link_made(&mut self, cx: &mut Context<Self>) {
        if self.shown.is_some() {
            self.look_for_repository(cx);
        }
    }

    pub fn working_directory(&self) -> PathBuf {
        self.thread.read(Thread::working_directory)
    }

    /// Closes what belongs to the folder the thread has left.
    pub(super) fn leave_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tools(window, cx);
        if let Page::Setup(form) = &self.page {
            let focused = form.name.focus_handle(cx).is_focused(window);
            self.page = Page::Chat;
            self.hold();
            if focused {
                self.focus(window, cx);
            }
        }
    }

    fn open_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread.read(|t| !t.needs_worktree() || t.busy()) {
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
                    chat.page = Page::Setup(Box::new(Setup { repo, base, name }));
                    chat.hold();
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn confirm_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Page::Setup(setup) = &self.page {
            let name = setup.name.read(cx).value().trim().to_owned();
            let base = setup.base.clone();
            let create = Action::CreateWorktree { branch: name, base };
            let _ = self.thread.desk(create);
            self.hear(window, cx);
        }
    }

    /// Opens Changes once the folder is checked, so that a deleted one is said,
    /// and can be mended, in the chat.
    pub(crate) fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.computer.is_some() {
            if self.shows_changes() && matches!(self.page, Page::Chat) {
                self.picker = None;
                self.show_review(window, cx);
            }
            return;
        }
        let ready = |t: &Thread| !t.busy() && t.reviewable();
        if self.thread.read(ready) && matches!(self.page, Page::Chat) && !self.bringing() {
            self.picker = None;
            self.hold();
            self.open(Opening::Changes, window, cx);
        }
    }

    pub(super) fn show_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = match &self.computer {
            Some(computer) => Source::There(self.thread.clone(), computer.clone()),
            None => {
                let Some(target) = self.thread.read(Thread::workspace) else {
                    return;
                };
                Source::Here(target)
            }
        };
        let (adds, earlier) = (self.can_bring(), self.thread.read(Thread::look_back));
        let review = match &self.tools.review {
            Some(review) => {
                review.update(cx, |review, cx| {
                    (review.adds, review.earlier) = (adds, earlier);
                    review.reopen(source, window, cx);
                });
                review.clone()
            }
            None => {
                let review = cx.new(|cx| {
                    let mut review = Review::new(source, window, cx);
                    (review.adds, review.earlier) = (adds, earlier);
                    review
                });
                cx.subscribe_in(&review, window, |this, _, _: &Closed, w, cx| {
                    this.back_to_chat(w, cx)
                })
                .detach();
                cx.subscribe_in(&review, window, |this, _, _: &Adding, w, cx| {
                    this.ask_to_bring(w, cx)
                })
                .detach();
                cx.subscribe_in(&review, window, |this, _, event: &Quote, w, cx| {
                    // What the user adds is about all of them, below an empty line.
                    this.quote(&format!("{}\n", event.0), w, cx)
                })
                .detach();
                cx.subscribe(&review, |this, _, all: &Commented, _| {
                    this.comments = all.clone();
                })
                .detach();
                cx.subscribe(&review, |this, _, _: &Renamed, _| {
                    let _ = this.thread.desk(Action::LookForRepository);
                })
                .detach();
                self.tools.review.insert(review).clone()
            }
        };
        self.page = Page::Review(review);
        self.hold();
        self.focus(window, cx);
        cx.notify();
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
        matches!(&self.page, Page::Review(review) if !review.read(cx).busy())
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
        self.hold();
        self.look_at_folders(cx);
        cx.emit(Published);
        self.focus(window, cx);
        cx.notify();
    }
}
