use super::{Chat, Page, Setup};
use crate::{
    glyph,
    press::{Fixed, Press, Subject},
    ui::{self, button},
};
use globe_engine::thread::{Action, Thread, WorkspaceChoice};
use gpui::{prelude::*, *};
use gpui_component::input::Input;

impl Subject for WorkspaceChoice {}

impl Chat {
    /// Where the thread works, in one quiet line under the composer.
    pub(in crate::chat) fn checkout_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let pin = self.thread.read(|thread| thread.comparison_pin().cloned());
        if matches!(self.picker, Some(crate::chat::Picker::Compare(_)))
            || self.in_scratch(cx)
            || (pin.is_none() && !self.thread.repository())
        {
            return None;
        }
        let mut line = div()
            .debug_selector(|| "git-bar".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(4.))
            .h(ui::pt(25.))
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED);
        let making = self.branching.then_some("Making the new thread…");
        let step = self
            .thread
            .preparing()
            .or(making)
            .map(|step| div().debug_selector(|| "preparing".into()).child(step));
        if let Some(pin) = pin {
            let title = if self.unsent() && step.is_none() {
                "Retry this run at"
            } else {
                "Copy at"
            };
            return Some(
                line.child(crate::chat::compare::base_line(&pin, title).min_w_0())
                    .children(step),
            );
        }
        let (draft, choice, can_branch, has_worktree) = self.thread.read(|thread| {
            let record = thread.record();
            (
                record.unsent(),
                thread.workspace_choice(),
                thread.can_branch(),
                record.worktree().is_some(),
            )
        });
        let locked = self.workspace_locked(cx);
        if draft && !has_worktree {
            for (mode, id, label, tip) in [
                (
                    WorkspaceChoice::Project,
                    "workspace-local",
                    "Local",
                    "Work directly in your project folder, including uncommitted changes.",
                ),
                (
                    WorkspaceChoice::NewWorktree,
                    "workspace-worktree",
                    "New worktree",
                    "Create a separate branch and folder for this thread.",
                ),
            ] {
                line = line.child(
                    button(id, label)
                        .quiet()
                        .small()
                        .selected(choice == mode)
                        .when(
                            !self.run_models.is_empty() && mode == WorkspaceChoice::Project,
                            |button| button.off("Choose one model to work in the project folder."),
                        )
                        .tip(tip)
                        .when_some(locked.filter(|_| choice != mode), |button, why| {
                            button.off(why)
                        })
                        .acts_on(mode)
                        .on_click(cx.listener(|this, mode, window, cx| {
                            this.choose_workspace(*mode, window, cx)
                        })),
                );
            }
        } else {
            let label = if has_worktree {
                "Worktree"
            } else if can_branch {
                "New worktree"
            } else {
                "Local"
            };
            line = line.child(label);
        }
        let name = |name: String| div().min_w_0().truncate().child(name);
        let line = if can_branch && locked.is_none() {
            let branch = self.thread.read(Thread::default_branch);
            let base = self.checkout_branch().unwrap_or_else(|| "HEAD".into());
            line.child(
                button("git-setup", "Choose a branch and base")
                    .quiet()
                    .small()
                    .min_w_0()
                    .flex_shrink(1.)
                    .gap(px(4.))
                    .tip(format!(
                        "Create {branch} from {base}, or choose another branch and base."
                    ))
                    .child(glyph::BRANCH.draw(ui::pt(15.), ui::MUTED))
                    .child(name(format!("From {base}")))
                    .child(glyph::OPEN.draw(ui::pt(14.), ui::MUTED))
                    .acts_on((branch, base.to_owned()))
                    .on_click(cx.listener(|this, _, w, cx| this.open_setup(w, cx))),
            )
        } else {
            line.child(glyph::BRANCH.draw(ui::pt(15.), ui::MUTED))
                .child(name(
                    self.checkout_branch().unwrap_or_else(|| "HEAD".into()),
                ))
        };
        let line = line.when(
            draft
                && (can_branch || has_worktree)
                && !self.behind
                && !self.detached
                && !self.is_side_chat()
                && !self.on_board()
                && self.run_models.is_empty(),
            |line| {
                let (id, tip) = if has_worktree {
                    (
                        "git-repositories",
                        "Choose Other repositories to add nested checkouts before sending.",
                    )
                } else {
                    (
                        "git-repositories-setup",
                        "Create the thread worktree first, then choose nested repositories.",
                    )
                };
                line.child(
                    button(id, "Repositories…")
                        .quiet()
                        .small()
                        .when(self.narrow, |b| b.icon(glyph::FOLDER_PLUS))
                        .tip(tip)
                        .when_some(locked, |button, reason| button.off(reason))
                        .acts_on(cx.entity().entity_id())
                        .on_click(cx.listener(move |chat, _, window, cx| {
                            if has_worktree {
                                window
                                    .dispatch_action(Box::new(crate::shell::OpenRepositories), cx);
                            } else {
                                chat.open_setup(window, cx);
                            }
                        })),
                )
            },
        );
        Some(line.children(step))
    }

    /// The way on from a worktree that somebody deleted.
    pub(in crate::chat) fn recreate_button(&self, cx: &mut Context<Self>) -> Div {
        let kept = self.thread.read(|thread| {
            let then = match thread.kept_last_reply() {
                true => "after the last reply",
                false => "before your last message, without what that reply changed",
            };
            thread.last_kept().map(|_| then)
        });
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                button("git-recreate", "Create it again")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.thread.desk(Action::RecreateFolder);
                        cx.notify();
                    })),
            )
            .children(kept.map(|then| {
                div()
                    .min_w_0()
                    .text_size(ui::pt(13.))
                    .text_color(ui::MUTED)
                    .child(format!(
                        "Globe kept the files as they were {then}. It puts them back, unless the branch has moved on since."
                    ))
            }))
    }

    pub(in crate::chat) fn setup_view(&self, form: &Setup, cx: &mut Context<Self>) -> Div {
        let creating = self.thread.preparing().is_some();
        let repo = &form.repo;
        let chat = cx.entity();
        let branches = uniform_list("git-bases", repo.branches.len() + 1, move |range, _, cx| {
            let Page::Setup(form) = &chat.read(cx).page else {
                return Vec::new();
            };
            range.map(|i| form.branch_row(i, chat.clone())).collect()
        });
        let bases = div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::SUNKEN)
            .child(branches.size_full());
        let note = if repo.dirty {
            "Your project has edits that aren’t committed. They stay in your folder and aren’t in the copy."
        } else {
            "The copy starts from the branch you choose. Your project folder stays as it is."
        };
        let card = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .max_h(px(520.))
            .max_w(px(560.))
            .gap(px(12.))
            .text_size(ui::pt(14.))
            .text_color(ui::STRONG)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(glyph::BRANCH.draw(ui::pt(18.), ui::ACCENT))
                    .child(
                        div()
                            .text_size(ui::pt(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("New worktree"),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_ellipsis_start()
                    .text_size(ui::pt(12.))
                    .text_color(ui::MUTED)
                    .child(ui::path(&repo.root)),
            )
            .child("New branch")
            .when(!creating, |card| {
                let id = form.name.entity_id();
                card.children(crate::shell::generation::branch_suggestion(
                    &form.name,
                    move |chat: &Chat, cx| {
                        let Page::Setup(form) = &chat.page else {
                            return None;
                        };
                        if form.name.entity_id() != id || chat.thread.preparing().is_some() {
                            return None;
                        }
                        let draft = chat.draft_value(cx);
                        chat.thread.read(|thread| {
                            let record = thread.record();
                            if !draft.trim().is_empty() {
                                Some(draft.to_string())
                            } else if !record.untitled() {
                                Some(record.title.clone())
                            } else {
                                None
                            }
                        })
                    },
                    cx,
                ))
            })
            .child(
                div().debug_selector(|| "git-branch-name".into()).child(
                    Input::new(&form.name)
                        .disabled(creating)
                        .aria_label("Name of the branch"),
                ),
            )
            .child("Start from")
            .child(bases)
            .child(
                div()
                    .text_color(if repo.dirty { ui::WARNING } else { ui::MUTED })
                    .text_size(ui::pt(13.))
                    .child(note)
                    .when(!self.detached && self.run_models.is_empty() && self.unsent(), |note| {
                        note.child("After creation, choose Repositories below your draft to add nested checkouts.")
                    }),
            )
            .when_some(self.thread.error(), |s, err| {
                s.child(
                    div()
                        .id("setup-error")
                        .debug_selector(|| "git-setup-error".into())
                        .max_h(px(45.))
                        .overflow_y_scroll()
                        .text_size(ui::pt(13.))
                        .text_color(ui::DANGER)
                        .child(err),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .when(creating, |row| {
                        row.child(
                            button("git-stop-setup", "Stop")
                                .acts_on(Fixed)
                                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                        )
                    })
                    .when(!creating, |row| {
                        row.child(
                            button("git-cancel-setup", "Cancel")
                                .acts_on(Fixed)
                                .on_click(cx.listener(|this, _, w, cx| {
                                    let _ = this.thread.desk(Action::ClearError);
                                    this.back_to_chat(w, cx)
                                })),
                        )
                    })
                    .child(
                        button(
                            "git-create",
                            if creating {
                                "Creating…"
                            } else {
                                "Create worktree"
                            },
                        )
                        .main()
                        .acts_on((form.name.read(cx).value(), form.base.clone()))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.confirm_setup(w, cx);
                        })),
                    ),
            );
        div()
            .debug_selector(|| "git-setup-view".into())
            .track_focus(&form.focus)
            .size_full()
            .p(px(25.))
            .flex()
            .justify_center()
            .items_center()
            .child(card)
            .on_key_down(cx.listener(
                |this, e: &KeyDownEvent, w, cx| match e.keystroke.key.as_str() {
                    "escape" => {
                        let _ = this.thread.desk(Action::ClearError);
                        this.back_to_chat(w, cx);
                    }
                    "enter" => this.confirm_setup(w, cx),
                    _ => {}
                },
            ))
    }
}

impl Setup {
    fn branch_row(&self, i: usize, chat: Entity<Chat>) -> Stateful<Div> {
        let base = if i == 0 {
            self.repo.branch.clone()
        } else {
            Some(self.repo.branches[i - 1].clone())
        };
        let selected = base == self.base;
        let label = base
            .clone()
            .unwrap_or_else(|| format!("HEAD · {}", &self.repo.head[..8]));
        div()
            .id(SharedString::from(format!("git-base-{label}")))
            .debug_selector(move || format!("git-base-{i}"))
            .role(Role::RadioButton)
            .aria_label(label.clone())
            .aria_toggled(selected.into())
            .flex()
            .w_full()
            .h(px(34.))
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .cursor_pointer()
            .when(selected, |s| s.bg(ui::SELECTED))
            .when(!selected, |s| s.hover(|s| s.bg(ui::HOVER)))
            .child(div().w(px(16.)).flex_shrink_0().when(selected, |s| {
                s.child(glyph::CHECK.draw(px(16.), ui::ACCENT))
            }))
            .child(div().min_w_0().flex_1().truncate().child(label))
            .when(i == 0, |s| {
                s.child(
                    div()
                        .text_size(ui::pt(12.))
                        .text_color(ui::MUTED)
                        .child("Current"),
                )
            })
            .acts_on(base)
            .on_click(move |base, _, cx| {
                chat.update(cx, |this, cx| {
                    if this.thread.preparing().is_none()
                        && let Page::Setup(form) = &mut this.page
                    {
                        form.base = base.clone();
                        cx.notify();
                    }
                });
            })
    }
}
