//! Read the selected server's checkout. Local Git and paths never participate.
mod branches;
mod index;
mod picker;
use super::{
    Server,
    inspect::{Changes, Patch},
};
use crate::{
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{collections::BTreeSet, sync::Arc};
use t3_client::{Checkout, Command, CommitOutcome, Error, GitStatus};

pub(super) struct Repository {
    checkout: Checkout,
    status: Option<Arc<GitStatus>>,
    selected: BTreeSet<String>,
    message: Entity<InputState>,
    state: State,
    branches: Option<branches::Browser>,
    choosing: bool,
}

enum State {
    Loading,
    NeedsRefresh,
    Ready,
    Review(String),
    EditingIndex,
    LoadingPreview,
    Staged(Changes),
    Committing,
    Completed(CommitOutcome),
    Failed(Error),
}

impl Repository {
    fn writing(&self) -> bool {
        matches!(self.state, State::Committing | State::EditingIndex)
    }
    pub(super) fn ready(&self) -> bool {
        matches!(self.state, State::Ready)
    }
    #[cfg(test)]
    pub(super) fn previewing(&self) -> bool {
        matches!(self.state, State::Staged(_))
    }
    #[cfg(test)]
    pub(super) fn completed(&self) -> bool {
        matches!(self.state, State::Completed(CommitOutcome::Created { .. }))
    }
}

impl Server {
    pub(super) fn invalidate_git(&mut self) {
        if let Some(repo) = &mut self.repository
            && !repo.writing()
            && !matches!(repo.state, State::Completed(_))
        {
            repo.status = None;
            repo.branches = None;
            repo.choosing = false;
            repo.state = State::NeedsRefresh;
        }
    }

    pub(super) fn git_disconnected(&mut self) {
        if self.git_pending() {
            self.uncertain = true;
            if let Some(repo) = &mut self.repository {
                repo.state = State::Failed(Error::Uncertain);
                repo.status = None;
            }
        } else {
            self.invalidate_git();
        }
    }

    pub(super) fn git_status_received(
        &mut self,
        checkout: Checkout,
        result: Result<Arc<GitStatus>, Error>,
        cx: &mut Context<Self>,
    ) {
        if let Some(repo) = &mut self.repository
            && repo.checkout == checkout
            && matches!(
                repo.state,
                State::Loading | State::EditingIndex | State::LoadingPreview
            )
        {
            match result {
                Ok(status) if status.checkout() == &repo.checkout => {
                    if matches!(repo.state, State::LoadingPreview) {
                        if status.staged_patch().is_none_or(str::is_empty) {
                            repo.state = State::Failed(Error::StaleSelection);
                            return;
                        }
                        repo.status = Some(status.clone());
                        let source = status.clone();
                        let work = cx.background_executor().spawn(async move {
                            Arc::new(Patch::new(
                                source.staged_patch().unwrap_or_default().to_owned(),
                                vec![],
                            ))
                        });
                        cx.spawn(async move |this, cx| {
                            let patch = work.await;
                            let _ = this.update(cx, |this, cx| {
                                if let Some(repo) = &mut this.repository
                                    && matches!(repo.state, State::LoadingPreview)
                                    && repo
                                        .status
                                        .as_ref()
                                        .is_some_and(|current| Arc::ptr_eq(current, &status))
                                {
                                    repo.state = State::Staged(Changes::new(patch));
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                        return;
                    }
                    repo.selected
                        .retain(|path| status.files().iter().any(|file| &file.path == path));
                    repo.status = Some(status);
                    repo.state = State::Ready;
                }
                Ok(_) => repo.state = State::Failed(Error::StaleSelection),
                Err(error) => {
                    self.uncertain |= repo.writing() && error == Error::Uncertain;
                    repo.state = State::Failed(error);
                }
            }
        }
    }

    pub(super) fn commit_received(
        &mut self,
        checkout: Checkout,
        result: Result<CommitOutcome, Error>,
    ) {
        if let Some(repo) = &mut self.repository
            && repo.checkout == checkout
            && matches!(repo.state, State::Committing)
        {
            if result == Err(Error::Uncertain) {
                self.uncertain = true;
            }
            repo.state = match result {
                Ok(outcome) => State::Completed(outcome),
                Err(error) => State::Failed(error),
            };
        }
    }
}

impl Server {
    pub(super) fn git_available(&self) -> bool {
        self.link.is_some()
            && !self.reconnecting
            && self.config.as_ref().is_some_and(|c| c.can_read_git)
            && self.checkout().is_some()
    }

    fn can_commit(&self, repo: &Repository) -> bool {
        self.git_available()
            && !self.background
            && !self.choosing_server
            && repo.branches.is_none()
            && self.config.as_ref().is_some_and(|c| c.can_write_git)
            && self.current_git(&repo.checkout)
            && !repo.choosing
            && repo
                .status
                .as_ref()
                .is_some_and(|status| status.can_commit())
    }

    pub(super) fn git_pending(&self) -> bool {
        self.repository.as_ref().is_some_and(Repository::writing)
    }

    pub(super) fn open_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git_available() || self.pending.is_some() || self.git_pending() {
            return;
        }
        let Some(checkout) = self.checkout() else {
            return;
        };
        self.open_repository(checkout, window, cx);
    }

    fn open_repository(&mut self, checkout: Checkout, window: &mut Window, cx: &mut Context<Self>) {
        if !self.current_git(&checkout) || self.git_pending() {
            return;
        }
        if self.send(Command::GitStatus(checkout.clone())) {
            self.detach_terminal();
            self.clear_diff_find();
            let message = cx.new(|cx| InputState::new(window, cx).placeholder("Commit message"));
            cx.subscribe(&message, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.repository = Some(Repository {
                checkout,
                status: None,
                selected: BTreeSet::new(),
                message,
                state: State::Loading,
                branches: None,
                choosing: false,
            });
        }
        cx.notify();
    }

    fn reload_git(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &self.repository else { return };
        if !self.git_available()
            || repo.writing()
            || matches!(
                repo.state,
                State::Loading | State::LoadingPreview | State::Staged(_) | State::Review(_)
            )
            || !self.current_git(&repo.checkout)
        {
            return;
        }
        if self.send(Command::GitStatus(repo.checkout.clone()))
            && let Some(repo) = &mut self.repository
        {
            if matches!(repo.state, State::Completed(_)) {
                repo.message
                    .update(cx, |input, cx| input.set_value("", w, cx));
                repo.selected.clear();
            }
            repo.state = State::Loading;
            repo.status = None;
        }
        cx.notify();
    }

    fn review_commit(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = &self.repository else { return };
        if !self.can_commit(repo) || !repo.ready() || repo.selected.is_empty() {
            return;
        }
        let message = repo.message.read(cx).value().trim().to_owned();
        if message.is_empty() || message.encode_utf16().count() > 10_000 {
            return;
        }
        if let Some(repo) = &mut self.repository {
            repo.state = State::Review(message);
        }
        cx.notify();
    }

    fn confirm_commit(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = &self.repository else { return };
        let (Some(status), State::Review(message)) = (&repo.status, &repo.state) else {
            return;
        };
        if !self.can_commit(repo)
            || repo.selected.is_empty()
            || repo.message.read(cx).value().trim() != message
        {
            return;
        }
        let command = Command::Commit {
            status: status.clone(),
            paths: repo.selected.iter().cloned().collect(),
            message: message.clone(),
        };
        if self.send(command)
            && let Some(repo) = &mut self.repository
        {
            repo.state = State::Committing;
        }
        cx.notify();
    }

    pub(super) fn git_view(&self, cx: &Context<Self>) -> Option<Div> {
        let repo = self.repository.as_ref()?;
        let choices = self.git_choices();
        let current = choices.contains(&repo.checkout);
        let mut root = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(18.))
            .gap(px(12.))
            .text_size(px(14.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Server Git"),
                    )
                    .when(
                        !choices.is_empty() && (choices.len() > 1 || !current || repo.choosing),
                        |bar| bar.child(self.repository_button(repo, cx)),
                    )
                    .when(
                        current
                            && !repo.choosing
                            && repo.ready()
                            && repo.status.as_ref().is_some_and(|s| s.is_repo()),
                        |bar| {
                            bar.child(
                                button(
                                    "remote-git-branches",
                                    if repo.branches.is_some() {
                                        "Changes"
                                    } else {
                                        "Branches"
                                    },
                                )
                                .small()
                                .acts_on(repo.message.entity_id())
                                .on_click(cx.listener(|s, _, w, cx| s.toggle_branches(w, cx))),
                            )
                        },
                    )
                    .when(!repo.choosing && repo.branches.is_none(), |bar| {
                        bar.child(
                            button("remote-git-refresh", "Refresh")
                                .small()
                                .when(
                                    !current
                                        || matches!(
                                            repo.state,
                                            State::Review(_)
                                                | State::Staged(_)
                                                | State::Loading
                                                | State::LoadingPreview
                                                | State::EditingIndex
                                                | State::Committing
                                        ),
                                    |b| b.off("Finish the current request first"),
                                )
                                .acts_on(repo.message.entity_id())
                                .on_click(cx.listener(|s, _, w, cx| s.reload_git(w, cx))),
                        )
                    })
                    .child(
                        button("remote-git-done", "Done")
                            .small()
                            .when(repo.writing(), |b| b.off("Waiting for the Git result"))
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, w, cx| {
                                if !s.git_pending() {
                                    s.repository = None;
                                    s.focus(w, cx);
                                    cx.notify();
                                }
                            })),
                    ),
            );
        if repo.choosing {
            return Some(root.child(self.repository_picker(choices, cx)));
        }
        if let Some(folder) = &repo.checkout.repository {
            root = root.child(
                div()
                    .truncate()
                    .text_ellipsis_middle()
                    .text_color(ui::MUTED)
                    .child(globe_core::readable::visible(&folder.path).into_owned()),
            );
        }
        match &repo.state {
            State::EditingIndex => {
                return Some(root.child("Updating the staged files on the server…"));
            }
            State::LoadingPreview => return Some(root.child("Reading the staged changes…")),
            State::Committing => {
                return Some(root.child("Checking the checkout and committing on the server…"));
            }
            State::Completed(outcome) => {
                return Some(root.child(match outcome {
                    CommitOutcome::Created { sha: Some(sha) } => {
                        format!("Committed {} on the server.", &sha[..sha.len().min(12)])
                    }
                    CommitOutcome::Created { sha: None } => "Committed on the server.".to_owned(),
                    CommitOutcome::Unchanged => "No changes to commit.".to_owned(),
                }));
            }
            State::Failed(error) => {
                return Some(root.child(div().text_color(ui::DANGER).child(error.to_string())));
            }
            _ if !current => {
                return Some(root.child(
                    "The checkout changed. Close Git and reopen it from the current thread.",
                ));
            }
            State::Loading => return Some(root.child("Reading the server checkout…")),
            State::NeedsRefresh => {
                return Some(root.child("Refresh to review changes in the current checkout."));
            }
            _ => {}
        }
        let status = repo.status.as_ref()?;
        if let Some(branches) = &repo.branches {
            return Some(root.child(branches.view(cx)));
        }
        if !status.is_repo() {
            return Some(root.child("This server folder has no Git repository."));
        }
        let branch = status.branch().unwrap_or("Detached HEAD");
        let tracking = status
            .upstream()
            .map(|(a, b)| format!(" · {a} ahead · {b} behind"))
            .unwrap_or_default();
        root = root
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{branch}{tracking}")),
            )
            .when(repo.checkout.repository.is_none(), |root| {
                root.child(
                    div()
                        .text_size(px(12.))
                        .truncate()
                        .text_color(ui::MUTED)
                        .child(globe_core::readable::visible(status.root()).into_owned()),
                )
            });
        if !status.complete() {
            return Some(
                root.child("The server omitted some changed files. Refresh before committing."),
            );
        }
        if status.files().is_empty() {
            return Some(root.child("No changes reported."));
        }
        let writable = self.can_commit(repo);
        if let State::Staged(changes) = &repo.state {
            return Some(root.child(self.staged_view(repo, status, changes, cx)));
        }
        let server = cx.entity();
        let rows = uniform_list(
            "remote-git-files",
            status.files().len(),
            move |range, _, cx| {
                let view = server.read(cx);
                let Some(repo) = view.repository.as_ref() else {
                    return vec![];
                };
                let Some(status) = &repo.status else {
                    return vec![];
                };
                range
                    .filter_map(|i| {
                        let file = status.files().get(i)?;
                        let path = file.path.clone();
                        let selected = repo.selected.contains(&path);
                        let mut row = div()
                            .h(px(38.))
                            .flex()
                            .gap(px(10.))
                            .items_center()
                            .px(px(8.))
                            .debug_selector(move || format!("remote-git-file-{i}"))
                            .border_b_1()
                            .border_color(ui::BORDER);
                        if writable && repo.ready() {
                            let weak = server.downgrade();
                            row = row.child(
                                button(
                                    ("remote-git-select", i),
                                    if selected { "Remove" } else { "Select" },
                                )
                                .small()
                                .quiet()
                                .selected(selected)
                                .acts_on((repo.message.entity_id(), path.clone()))
                                .on_click(
                                    move |(id, path), _, cx| {
                                        let _ = weak.update(cx, |s, cx| {
                                            let Some(repo) = &mut s.repository else {
                                                return;
                                            };
                                            if repo.message.entity_id() != *id || !repo.ready() {
                                                return;
                                            }
                                            if !repo.selected.remove(path) {
                                                repo.selected.insert(path.clone());
                                            }
                                            cx.notify();
                                        });
                                    },
                                ),
                            );
                        } else if selected {
                            row = row.child(div().text_color(ui::ACCENT).child("Selected"));
                        }
                        row = row
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(ui::code(cx))
                                    .child(globe_core::readable::visible(&path).into_owned()),
                            )
                            .child(
                                div()
                                    .text_color(ui::GOOD)
                                    .child(format!("+{}", file.insertions)),
                            )
                            .child(
                                div()
                                    .text_color(ui::DANGER)
                                    .child(format!("−{}", file.deletions)),
                            );
                        if writable
                            && repo.ready()
                            && let Some(index) = status.index()
                        {
                            row = Self::index_buttons(&server, repo, row, index, i, &path);
                        }
                        Some(row)
                    })
                    .collect()
            },
        )
        .flex_1()
        .min_h_0()
        .w_full();
        root = root.child(rows);
        if writable {
            if let State::Review(message) = &repo.state {
                let destination = if status.default_branch() {
                    "the default branch"
                } else {
                    "branch"
                };
                root = root
                    .child(div().text_color(ui::WARNING).child(format!(
                        "Commit {} selected files to {destination} {branch}?",
                        repo.selected.len()
                    )))
                    .when(status.index().is_some_and(|index|repo.selected.iter().any(|path|index.unstaged(path)&&index.staged(path))), |root| {
                        root.child(div().text_color(ui::WARNING).child("This includes unstaged edits to the selected files. To commit only staged changes, go back and choose Review staged changes."))
                    })
                    .child(div().truncate().child(message.clone()))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(button("remote-git-back", "Back").acts_on(Fixed).on_click(
                                cx.listener(|s, _, _, cx| {
                                    if let Some(repo) = &mut s.repository
                                        && matches!(repo.state, State::Review(_))
                                    {
                                        repo.state = State::Ready;
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child(
                                button("remote-git-confirm", "Commit selected files")
                                    .main()
                                    .acts_on((
                                        repo.checkout.thread_id.clone(),
                                        repo.message.entity_id(),
                                    ))
                                    .on_click(cx.listener(|s, _, _, cx| s.confirm_commit(cx))),
                            ),
                    );
            } else {
                let text = repo.message.read(cx).value();
                if let Some(index) = status.index()
                    && index.staged_count() > 0
                {
                    root = root.child(self.staged_summary(repo, index, cx));
                }
                root = root.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .debug_selector(|| "remote-git-message".into())
                                .child(
                                    Input::new(&repo.message)
                                        .aria_label("Commit message")
                                        .w_full(),
                                ),
                        )
                        .child(
                            button(
                                "remote-git-review",
                                format!("Review commit · {}", repo.selected.len()),
                            )
                            .when(repo.selected.is_empty(), |b| {
                                b.off("Select at least one changed file")
                            })
                            .when(text.trim().is_empty(), |b| b.off("Enter a commit message"))
                            .when(text.encode_utf16().count() > 10_000, |b| {
                                b.off("Shorten the commit message")
                            })
                            .acts_on(repo.message.entity_id())
                            .on_click(cx.listener(|s, _, _, cx| s.review_commit(cx))),
                        ),
                );
            }
        } else {
            root = root.child(
                div().text_size(px(12.)).text_color(ui::MUTED).child(
                    if self.config.as_ref().is_some_and(|c| c.can_write_git)
                        && !repo
                            .checkout
                            .repository
                            .as_ref()
                            .is_some_and(|f| f.orbit_git_write == Some(false))
                    {
                        "Open the matching repository root and branch to commit."
                    } else {
                        "Read-only Git access."
                    },
                ),
            );
        }
        Some(root)
    }
}
