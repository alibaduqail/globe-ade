//! The thread details card uses the same checked actions as the toolbar and palette.
use super::{Chat, Tool};
use crate::{
    glyph::{self, Glyph},
    open,
    shell::project_badge,
    spaces::Project,
    ui::{self, button},
};
use globe_engine::thread::Thread;
use gpui::{prelude::*, *};

#[derive(Default)]
pub(super) struct Details {
    pub(super) companion: bool,
    project: SharedString,
    mark: String,
    /// Wide chats have an inspector by default. On narrow panes it opens over the chat.
    shown: Option<bool>,
}

impl Chat {
    pub(crate) fn label_project(&mut self, project: &Project, cx: &mut Context<Self>) {
        let name = project.name();
        let mark = project.mark();
        let initial = self.details.project.is_empty();
        if self.details.project.as_str() != name || self.details.mark != mark {
            self.details.project = name.into();
            self.details.mark = mark;
            if !initial && self.shown.is_some() {
                cx.notify();
            }
        }
    }

    pub(super) fn breadcrumb(&self, cx: &App) -> Option<Div> {
        let label = &self.details.project;
        if self.narrow || label.is_empty() {
            return None;
        }
        let tint = rgb(self.graph.read(cx).theme.top.colors().1);
        Some(
            div()
                .debug_selector(|| "thread-project".into())
                .flex()
                .items_center()
                .gap(px(7.))
                .ml(px(5.))
                .text_color(ui::MUTED)
                .child(project_badge(self.details.mark.clone(), tint, 17.))
                .child(div().max_w(px(150.)).truncate().child(label.clone()))
                .child(div().ml(px(4.)).text_color(ui::FAINT).child("/")),
        )
    }

    pub(super) fn details_visible(&self) -> bool {
        self.details.shown.unwrap_or(!self.narrow)
    }

    pub(crate) fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.details.shown = Some(!self.details_visible());
        cx.notify();
    }

    pub(super) fn details_button(&self, cx: &Context<Self>) -> ui::Button {
        let shown = self.details_visible();
        let label = if shown {
            "Hide thread details"
        } else {
            "Show thread details"
        };
        button("toggle-details", label)
            .icon(glyph::SPLIT)
            .quiet()
            .selected(shown)
            .text_color(if shown { ui::STRONG } else { ui::MUTED })
            .acts_on(label)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_details(cx)))
    }

    pub(super) fn details_card(&self, cx: &Context<Self>) -> Div {
        let cwd = self.working_directory();
        let place = ui::path(&cwd);
        let label = if cfg!(target_os = "macos") {
            "This Mac"
        } else {
            "This computer"
        };
        let row = |id, label: &'static str, icon: Glyph| {
            button(id, label)
                .quiet()
                .w_full()
                .h(px(32.))
                .justify_start()
                .gap(px(9.))
                .px(px(9.))
                .rounded(px(7.))
                .child(icon.draw(px(16.), ui::MUTED))
                .child(div().flex_1().min_w_0().truncate().child(label))
        };
        let available = self.can_open_tool(cx);
        let tool = |id, name, icon, tool| {
            row(id, name, icon)
                .when(!available, |b| b.off("Wait for the workspace to be ready"))
                .acts_on(cwd.clone())
                .on_click(cx.listener(move |this, _, w, cx| this.open_tool(tool, w, cx)))
        };
        let mut card = div()
            .id("thread-details")
            .debug_selector(|| "thread-details".into())
            .w_full()
            .max_h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(7.))
            .rounded(px(14.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::SIDEBAR)
            .text_color(ui::TEXT)
            .text_size(px(13.))
            .child(
                row("thread-folder", label, glyph::SPACES)
                    .name(open::SHOW)
                    .tip(format!("{} · {place}", open::SHOW))
                    .child(glyph::AWAY.draw(px(14.), ui::FAINT))
                    .acts_on(cwd.clone())
                    .on_click(cx.listener(|this, _, _, cx| this.hand_over(open::Task::Show, cx))),
            )
            .child(
                div()
                    .mx(px(9.))
                    .mb(px(7.))
                    .text_size(px(11.))
                    .truncate()
                    .text_color(ui::FAINT)
                    .child(place),
            );
        if let Some(editor) = open::editor(cx) {
            card = card.child(
                row("details-editor", editor.title, glyph::EDIT)
                    .acts_on((cwd.clone(), editor.title))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hand_over(|path| open::Task::Edit(editor.clone(), path, None), cx);
                    })),
            );
        }
        let configured = self.environment.read(cx);
        let scripts = if configured.setup.is_empty()
            && configured.build.is_empty()
            && configured.launch.is_empty()
        {
            "Add project script"
        } else {
            "Project scripts"
        };
        card = card
            .child(tool("details-run", scripts, glyph::TOOL, Tool::Run))
            .child(tool("details-files", "Files", glyph::FILES, Tool::Files))
            .child(tool(
                "details-links",
                "Linked items",
                glyph::LINK,
                Tool::Links,
            ))
            .child(tool(
                "details-terminal",
                "Terminal",
                glyph::TERMINAL,
                Tool::Terminal,
            ))
            .children(self.side_chat_details(cx));
        if self.thread.repository() && !self.in_scratch(cx) {
            card = card.child(
                div()
                    .h(px(1.))
                    .mx(px(5.))
                    .my(px(6.))
                    .bg(ui::BORDER)
                    .flex_shrink_0(),
            );
            let branch = self.checkout_branch();
            if let Some(branch) = branch {
                let copy = branch.clone();
                card = card.child(
                    button("copy-branch", "Copy branch name")
                        .quiet()
                        .w_full()
                        .h(px(32.))
                        .justify_start()
                        .gap(px(9.))
                        .px(px(9.))
                        .tip(format!("Copy branch name · {branch}"))
                        .child(glyph::BRANCH.draw(px(16.), ui::MUTED))
                        .child(div().min_w_0().flex_1().truncate().child(branch))
                        .acts_on(copy)
                        .on_click(|branch, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(branch.clone()))
                        }),
                );
            }
            if self.supports_github() {
                card = card.child(tool(
                    "details-pr",
                    "Pull request",
                    glyph::REVIEWS,
                    Tool::GitHub,
                ));
            }
            if self.reviewable() {
                let count = self.thread.read(Thread::outside);
                card = card.child(
                    row("details-changes", "Review changes", glyph::EDITS)
                        .when(self.thread.busy() || self.bringing(), |b| {
                            b.off("Wait for the current operation to finish")
                        })
                        .when(count > 0, |b| {
                            b.child(div().text_color(ui::MUTED).child(count.to_string()))
                        })
                        .acts_on(cwd)
                        .on_click(cx.listener(|this, _, w, cx| this.open_review(w, cx))),
                );
            }
        }
        div()
            .debug_selector(|| "details-column".into())
            .h_full()
            .w(px(258.))
            .flex_shrink_0()
            .pr(px(14.))
            .pt(px(12.))
            .pb(px(16.))
            .when(self.narrow, |s| s.absolute().top_0().right_0())
            .child(card)
    }
}
