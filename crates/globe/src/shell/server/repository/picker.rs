use super::{Checkout, Error, Repository, Server, State, button, ui};
use globe_core::readable::visible;
use gpui::{prelude::*, *};

impl crate::press::Subject for Checkout {}

impl Server {
    pub(super) fn git_choices(&self) -> Vec<Checkout> {
        if self.git_available()
            && let (Some(shell), Some(thread)) = (&self.shell, &self.detail)
        {
            shell.git_checkouts(&thread.id)
        } else {
            Vec::new()
        }
    }

    pub(super) fn current_git(&self, checkout: &Checkout) -> bool {
        self.git_choices().contains(checkout)
    }

    pub(in crate::shell::server) fn check_git_selection(&mut self) {
        if self
            .repository
            .as_ref()
            .is_some_and(|repo| !repo.writing() && !self.current_git(&repo.checkout))
            && let Some(repo) = &mut self.repository
        {
            repo.selected.clear();
            repo.branches = None;
            repo.status = None;
            repo.choosing = false;
            repo.state = State::Failed(Error::StaleSelection);
        }
    }

    pub(super) fn repository_button(&self, repo: &Repository, cx: &Context<Self>) -> ui::Button {
        button(
            "remote-git-repositories",
            if repo.choosing {
                "Back"
            } else {
                "Repositories"
            },
        )
        .small()
        .when(
            repo.writing() || matches!(repo.state, State::Loading | State::LoadingPreview),
            |b| b.off("Wait for the current request"),
        )
        .when(
            matches!(repo.state, State::Review(_) | State::Staged(_)),
            |b| b.off("Go back to the file list first"),
        )
        .when(
            !matches!(repo.state, State::Completed(_) | State::Failed(_))
                && !repo.message.read(cx).value().trim().is_empty(),
            |b| b.off("Commit or clear the message before switching repositories"),
        )
        .acts_on(repo.message.entity_id())
        .on_click(cx.listener(|s, _, _, cx| {
            if let Some(repo) = &mut s.repository
                && !repo.writing()
            {
                repo.choosing = !repo.choosing;
                cx.notify();
            }
        }))
    }

    pub(super) fn repository_picker(
        &self,
        choices: Vec<Checkout>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let server = cx.entity();
        uniform_list("remote-git-choices", choices.len(), move |range, _, cx| {
            let s = server.read(cx);
            let Some(repo) = &s.repository else {
                return vec![];
            };
            range
                .filter_map(|i| {
                    let choice = choices.get(i)?;
                    let name = choice
                        .repository
                        .as_ref()
                        .map_or("Project folder", |folder| &folder.name);
                    let read_only = !s.config.as_ref().is_some_and(|c| c.can_write_git)
                        || choice
                            .repository
                            .as_ref()
                            .is_some_and(|f| f.orbit_git_write == Some(false));
                    let selected = choice == &repo.checkout;
                    let weak = server.downgrade();
                    Some(
                        div()
                            .flex()
                            .items_center()
                            .h(px(60.))
                            .gap(px(10.))
                            .border_b_1()
                            .border_color(ui::BORDER)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(visible(name).into_owned()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(ui::MUTED)
                                            .truncate()
                                            .text_ellipsis_middle()
                                            .child(visible(&choice.cwd).into_owned()),
                                    ),
                            )
                            .when(read_only, |row| {
                                row.child(div().text_color(ui::MUTED).child("Read only"))
                            })
                            .child(
                                button(
                                    ("remote-git-repository", i),
                                    if selected { "Current" } else { "Open" },
                                )
                                .small()
                                .selected(selected)
                                .acts_on(choice.clone())
                                .on_click(
                                    move |checkout, w, cx| {
                                        let _ = weak.update(cx, |s, cx| {
                                            if let Some(repo) = &mut s.repository
                                                && repo.choosing
                                            {
                                                if repo.checkout == *checkout {
                                                    repo.choosing = false;
                                                    cx.notify();
                                                } else {
                                                    s.open_repository(checkout.clone(), w, cx);
                                                }
                                            }
                                        });
                                    },
                                ),
                            ),
                    )
                })
                .collect()
        })
        .flex_1()
        .min_h_0()
        .w_full()
    }
}
