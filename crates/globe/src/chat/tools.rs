use super::{Chat, Page, submission::Submission, view::button};
use crate::{
    press::{Fixed, Press},
    terminal::{TerminalAction, TerminalPane},
};
use globe_core::git::{Checked, Workspace};
use gpui::{prelude::*, *};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Terminal,
    Run,
    Files,
    GitHub,
}

pub(super) enum Intent {
    Prompt(Submission),
    Open(Tool),
    File(PathBuf),
}

#[derive(Default)]
pub(super) struct Tools {
    active: Option<Tool>,
    pub docked: bool,
    github: Option<Entity<crate::github::GitHub>>,
    files: Option<Entity<crate::explorer::Explorer>>,
    run: Option<Entity<crate::environment::RunPanel>>,
    terminal: Option<Entity<TerminalPane>>,
}

impl Tools {
    pub(super) fn terminal_focused(&self, window: &Window, cx: &App) -> bool {
        let terminal = self.terminal.as_ref();
        self.active == Some(Tool::Terminal)
            && terminal
                .is_some_and(|pane| pane.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    /// Whether closing the tools could stop a process or lose an edit.
    pub fn in_use(&self) -> bool {
        self.terminal.is_some() || self.run.is_some()
    }
}

impl Chat {
    pub(super) fn in_workspace(
        &mut self,
        intent: Intent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.record.worktree().is_some() {
            self.check_workspace(intent, window, cx);
        } else if self.needs_worktree() {
            self.create_checkout(self.default_branch(), None, Some(intent), window, cx);
        } else {
            // A project folder has no branch to check, so nothing waits for it.
            match Workspace::Project(self.record.project.clone()).check() {
                Ok(cwd) => self.ready(cwd, intent, window, cx),
                Err(error) => self.checkout_error(error, cx),
            }
        }
    }

    pub(super) fn ready(
        &mut self,
        cwd: Checked,
        intent: Intent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = window.focused(cx);
        let foreground = previous.as_ref() == Some(&self.draft_focus(window, cx));
        match intent {
            Intent::Prompt(submission) => return self.submit_in(cwd, submission, window, cx),
            Intent::File(path) => {
                self.ready(cwd, Intent::Open(Tool::Files), window, cx);
                if let Some(view) = &self.tools.files {
                    view.update(cx, |view, cx| view.open(path, cx));
                }
            }
            Intent::Open(Tool::GitHub) => {
                let Some(target) = self.target() else {
                    self.error =
                        Some("Open GitHub from a thread with its own Git worktree.".into());
                    cx.notify();
                    return;
                };
                if let Some(view) = &self.tools.github {
                    view.update(cx, |view, cx| view.refresh(cx));
                } else {
                    let view = cx.new(|cx| {
                        crate::github::GitHub::new(target, &self.record.title, window, cx)
                    });
                    cx.subscribe_in(
                        &view,
                        window,
                        |chat, _, event: &crate::github::Address, w, cx| {
                            chat.append_draft(&event.0, w, cx);
                            if chat.tools.docked {
                                chat.draft(w, cx).focus_handle(cx).focus(w, cx);
                            } else {
                                chat.hide_tool(w, cx);
                            }
                        },
                    )
                    .detach();
                    self.tools.github = Some(view);
                }
                self.tools.active = Some(Tool::GitHub);
            }
            Intent::Open(Tool::Files) => {
                if self.tools.files.is_none() {
                    let files =
                        cx.new(|cx| crate::explorer::Explorer::new(cwd.into_path(), window, cx));
                    cx.subscribe_in(
                        &files,
                        window,
                        |chat, _, event: &crate::explorer::Attach, w, cx| {
                            chat.append_draft(&crate::files::mention(&event.0), w, cx);
                            if chat.tools.docked {
                                chat.draft(w, cx).focus_handle(cx).focus(w, cx);
                            } else {
                                chat.hide_tool(w, cx);
                            }
                        },
                    )
                    .detach();
                    self.tools.files = Some(files);
                }
                self.tools.active = Some(Tool::Files);
            }
            Intent::Open(Tool::Run) => {
                let Some(workspace) = self.workspace() else {
                    return;
                };
                self.tools.run.get_or_insert_with(|| {
                    let environment = self.environment.clone();
                    cx.new(|cx| {
                        crate::environment::RunPanel::new(workspace, environment, window, cx)
                    })
                });
                self.tools.active = Some(Tool::Run);
            }
            Intent::Open(Tool::Terminal) => {
                if self.tools.terminal.is_none() {
                    let pane = cx.new(|cx| TerminalPane::new(cwd, window, cx));
                    cx.subscribe_in(&pane, window, |chat, _, action, w, cx| match action {
                        TerminalAction::End => {
                            chat.tools.terminal = None;
                            chat.hide_tool(w, cx);
                        }
                        TerminalAction::Restart => {
                            if chat.can_open_tool() {
                                chat.tools.terminal = None;
                                chat.tools.active = None;
                                chat.open_tool(Tool::Terminal, w, cx);
                            }
                        }
                    })
                    .detach();
                    self.tools.terminal = Some(pane);
                }
                self.tools.active = Some(Tool::Terminal);
            }
        }
        if foreground {
            self.focus(window, cx);
        } else if let Some(handle) = previous {
            handle.focus(window, cx);
        }

        cx.notify();
    }

    pub(super) fn append_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.draft(window, cx).update(cx, |draft, cx| {
            let value = draft.value();
            let before = value.get(..draft.cursor()).unwrap_or_default();
            let separator = if before.is_empty() || before.ends_with(char::is_whitespace) {
                ""
            } else {
                " "
            };
            draft.insert(format!("{separator}{text} "), window, cx);
        });
    }

    fn hide_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools.active = None;
        self.tools.docked = false;
        self.focus(window, cx);
        cx.notify();
    }

    /// See [`Chat::move_to`].
    pub(super) fn close_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self
            .tool_focus(cx)
            .is_some_and(|focus| focus.contains_focused(window, cx));
        self.tools = Tools::default();
        if focused {
            self.focus(window, cx);
        }
    }

    pub(crate) fn supports_github(&self) -> bool {
        self.record.worktree().is_some() || self.checkout.repository && self.can_branch()
    }

    pub(crate) fn can_open_tool(&self) -> bool {
        self.checkout.preparing.is_none()
            && !self.archived()
            && matches!(self.checkout.page, Page::Chat)
            && self.rename.is_none()
    }

    pub(crate) fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_tool() {
            return;
        }
        self.picker = None;
        self.tools.active = None;
        self.focus(window, cx);
        self.error = None;
        self.in_workspace(Intent::File(path), window, cx);
    }

    pub(crate) fn open_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_tool() {
            return;
        }
        if self.tools.active == Some(tool) {
            return self.hide_tool(window, cx);
        }
        self.picker = None;
        self.tools.active = None;
        self.focus(window, cx);
        self.error = None;
        self.in_workspace(Intent::Open(tool), window, cx);
    }

    pub(super) fn tool_focus(&self, cx: &App) -> Option<FocusHandle> {
        match self.tools.active? {
            Tool::GitHub => Some(self.tools.github.as_ref()?.read(cx).focus_handle()),
            Tool::Files => Some(self.tools.files.as_ref()?.read(cx).focus_handle(cx)),
            Tool::Run => Some(self.tools.run.as_ref()?.read(cx).focus_handle(cx)),
            Tool::Terminal => Some(self.tools.terminal.as_ref()?.read(cx).focus_handle(cx)),
        }
    }

    pub(super) fn tool_view(&self) -> Option<Div> {
        let panel = div().flex_1().min_h_0().min_w_0().overflow_hidden();
        Some(match self.tools.active? {
            Tool::GitHub => panel.child(self.tools.github.clone()?),
            Tool::Files => panel.child(self.tools.files.clone()?),
            Tool::Run => panel.child(self.tools.run.clone()?),
            Tool::Terminal => panel.child(self.tools.terminal.clone()?),
        })
    }

    pub(super) fn tool_bar(&self, cx: &mut Context<Self>) -> Div {
        let mut bar = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .px(px(14.))
            .h(px(38.))
            .gap(px(4.))
            .border_b_1()
            .border_color(rgba(0xffffff0e));
        if self.tools.active.is_some() {
            bar = bar.child(
                button("tool-back", "‹ Chat")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.hide_tool(w, cx))),
            );
        }
        for (id, title, tool) in [
            ("terminal", "Terminal", Tool::Terminal),
            ("run", "Run", Tool::Run),
            ("files", "Files", Tool::Files),
            ("github", "GitHub", Tool::GitHub),
        ] {
            if tool == Tool::GitHub && !self.supports_github() {
                continue;
            }
            bar = bar.child(
                button(id, title)
                    .px(px(8.))
                    .text_size(px(12.))
                    .h(px(25.))
                    .when(self.tools.active == Some(tool), |b| b.bg(rgb(0x473e64)))
                    .acts_on(Fixed)
                    .on_click(cx.listener(move |this, _, w, cx| this.open_tool(tool, w, cx))),
            );
        }
        if self.tools.active.is_some() {
            let title = if self.tools.docked { "Expand" } else { "Split" };
            bar = bar.child(div().flex_1()).child(
                button("tool-split", title)
                    .text_size(px(12.))
                    .h(px(25.))
                    .px(px(8.))
                    .acts_on(title)
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.tools.docked = !this.tools.docked;
                        this.focus(w, cx);
                        cx.notify();
                    })),
            );
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        archive::Worker,
        chat::tests::{click, open},
        history::Record,
    };
    use gpui::TestAppContext;
    #[gpui::test]
    fn explorer_reference_preserves_draft_and_cursor(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("design spec.md"), "Design notes").unwrap();
        let worker = Worker::start(tmp.path().join("support"));
        let (chat, w) = open(cx, Record::new(root), &worker);
        w.simulate_input("Explain");
        click(w, "files");
        w.run_until_parked();
        click(w, "explorer-row-0");
        w.run_until_parked();
        click(w, "explorer-attach");
        w.run_until_parked();
        w.simulate_input("please");
        chat.read_with(w, |chat, cx| {
            assert_eq!(
                chat.draft_field().unwrap().read(cx).value().as_ref(),
                r#"Explain @"design spec.md" please"#
            );
            assert!(chat.tools.active.is_none());
            assert!(chat.record.session.turns().is_empty());
        });
    }
}
