use super::{Changes, Repository, Server, State};
use crate::{
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::Input;
use std::sync::Arc;
use t3_client::{Command, GitIndex, GitStatus, IndexAction};

impl Server {
    fn request_index(&mut self, action: IndexAction, cx: &mut Context<Self>) {
        let Some(repo) = &self.repository else { return };
        let Some(status) = repo.status.as_ref() else {
            return;
        };
        if !self.can_commit(repo) || status.index().is_none() {
            return;
        }
        let next = match &action {
            IndexAction::Preview if repo.ready() => State::LoadingPreview,
            IndexAction::Stage(_) | IndexAction::Unstage(_) if repo.ready() => State::EditingIndex,
            IndexAction::CommitStaged(message)
                if matches!(repo.state, State::Staged(_))
                    && !message.is_empty()
                    && message.encode_utf16().count() <= 10_000
                    && message == repo.message.read(cx).value().trim() =>
            {
                State::Committing
            }
            _ => return,
        };
        if self.send(Command::Index {
            status: status.clone(),
            action,
        }) && let Some(repo) = &mut self.repository
        {
            repo.state = next;
        }
        cx.notify();
    }

    pub(super) fn index_buttons(
        server: &Entity<Self>,
        repo: &Repository,
        mut row: Div,
        index: &GitIndex,
        i: usize,
        path: &str,
    ) -> Div {
        for (show, id, label, action) in [
            (
                index.unstaged(path),
                "remote-git-stage",
                "Stage",
                IndexAction::Stage as fn(Vec<String>) -> IndexAction,
            ),
            (
                index.staged(path),
                "remote-git-unstage",
                "Unstage",
                IndexAction::Unstage,
            ),
        ] {
            if !show {
                continue;
            }
            let weak = server.downgrade();
            row = row.child(
                button((id, i), label)
                    .small()
                    .quiet()
                    .acts_on((
                        (repo.message.entity_id(), index.revision().to_owned()),
                        path.to_owned(),
                    ))
                    .on_click(move |(_, path), _, cx| {
                        let _ = weak.update(cx, |s, cx| {
                            s.request_index(action(vec![path.clone()]), cx);
                        });
                    }),
            );
        }
        row
    }

    pub(super) fn staged_summary(
        &self,
        repo: &Repository,
        index: &GitIndex,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .text_color(ui::MUTED)
                    .child(format!("{} staged", index.staged_count())),
            )
            .child(
                button("remote-git-preview", "Review staged changes")
                    .small()
                    .acts_on((repo.message.entity_id(), index.revision().to_owned()))
                    .on_click(cx.listener(|s, _, _, cx| s.request_index(IndexAction::Preview, cx))),
            )
    }

    pub(super) fn staged_view(
        &self,
        repo: &Repository,
        status: &Arc<GitStatus>,
        changes: &Changes,
        cx: &Context<Self>,
    ) -> Div {
        let text = repo.message.read(cx).value();
        let copy = status.clone();
        let count = status.index().map_or(0, GitIndex::staged_count);
        let target = if status.default_branch() {
            "default branch"
        } else {
            "branch"
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        button("remote-git-back", "Back")
                            .small()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(repo) = &mut s.repository
                                    && matches!(repo.state, State::Staged(_))
                                {
                                    repo.state = State::Ready;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ui::MUTED)
                            .child(format!(
                                "{count} staged · {target} {}",
                                status.branch().unwrap_or_default()
                            )),
                    )
                    .child(
                        button("remote-git-copy", "Copy diff")
                            .quiet()
                            .small()
                            .acts_on(repo.message.entity_id())
                            .on_click(move |_, _, cx| {
                                if let Some(patch) = copy.staged_patch() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        patch.to_owned(),
                                    ));
                                }
                            }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(changes.lines(self.diff_mode, cx)),
            )
            .child(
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
                        button("remote-git-commit-staged", "Commit staged")
                            .main()
                            .when(!self.can_commit(repo), |b| {
                                b.off("Review the current checkout first")
                            })
                            .when(text.trim().is_empty(), |b| b.off("Enter a commit message"))
                            .when(text.encode_utf16().count() > 10_000, |b| {
                                b.off("Shorten the commit message")
                            })
                            .acts_on((repo.message.entity_id(), text))
                            .on_click(cx.listener(
                                |s, (_, text): &(EntityId, SharedString), _, cx| {
                                    s.request_index(
                                        IndexAction::CommitStaged(text.trim().to_owned()),
                                        cx,
                                    )
                                },
                            )),
                    ),
            )
    }
}
