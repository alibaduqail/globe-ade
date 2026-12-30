use super::{Chat, Page, Setup};
use crate::{
    glyph,
    press::{Fixed, Press},
    ui::{self, button},
};
use globe_engine::thread::{Action, Thread};
use gpui::{prelude::*, *};
use gpui_component::input::Input;

impl Chat {
    /// Where the thread works, in one quiet line under the composer.
    pub(in crate::chat) fn checkout_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let pin = self.thread.read(|thread| thread.comparison_pin().cloned());
        if matches!(self.picker, Some(crate::chat::Picker::Compare(_)))
            || (pin.is_none() && !self.thread.repository())
        {
            return None;
        }
        let line = div()
            .debug_selector(|| "git-bar".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .px(px(6.))
            .gap(px(6.))
            .h(ui::pt(18.))
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED)
            .child(glyph::BRANCH.draw(ui::pt(16.), ui::ACCENT));
        let name = |name: String| div().min_w_0().truncate().child(name);
        let can_edit = !self.thread.busy() && self.rename.is_none();
        let branch = self
            .thread
            .read(|thread| thread.record().worktree().map(|tree| tree.branch.clone()));
        let line = if let Some(pin) = pin {
            let title = if can_edit {
                "Retry this run at"
            } else {
                "Copy at"
            };
            line.child(crate::chat::compare::base_line(&pin, title).min_w_0())
        } else if let Some(branch) = branch {
            line.child(name(branch))
        } else if self.thread.read(Thread::can_branch) {
            let branch = self.thread.read(Thread::default_branch);
            line.child(name(match self.base_now() {
                Some(base) => format!("New branch {branch} from {base}"),
                None => format!("New branch {branch}"),
            }))
            .when(can_edit, |line| {
                line.child(
                    button("git-setup", "Change branch…")
                        .quiet()
                        .small()
                        // The line is 18 high, and a pointer needs 24.
                        .my(px(-4.))
                        .px(px(4.))
                        .text_color(ui::LINK)
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.open_setup(w, cx))),
                )
            })
        } else {
            line.child(name("Works directly in your project folder".into()))
        };
        let making = self.branching.then_some("Making the new thread…");
        let step = self.thread.preparing().or(making);
        Some(line.when_some(step, |line, step| {
            line.child(div().debug_selector(|| "preparing".into()).child(step))
        }))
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
                            .child("A copy for this thread"),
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
            .child("Name of its branch")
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
                    .child(note),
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
                                "Create copy"
                            },
                        )
                        .main()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.confirm_setup(w, cx);
                        })),
                    ),
            );
        div()
            .debug_selector(|| "git-setup-view".into())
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
            .id(("base", i))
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
