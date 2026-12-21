use super::{Chat, Page, view::button};
use crate::terminal::{Closed, TerminalPane};
use gpui::{prelude::*, *};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Terminal,
    Run,
}

pub(super) enum Intent {
    Prompt(String),
    Open(Tool),
}

#[derive(Default)]
pub(super) struct Tools {
    active: Option<Tool>,
    run: Option<Entity<crate::environment::RunPanel>>,
    terminal: Option<Entity<TerminalPane>>,
}

impl Tools {
    pub fn is_empty(&self) -> bool {
        self.terminal.is_none() && self.run.is_none()
    }
}

impl Chat {
    pub(super) fn in_workspace(
        &mut self,
        intent: Intent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.record.worktree.is_some() {
            self.check_workspace(intent, window, cx);
        } else if self.needs_worktree() {
            self.create_checkout(self.default_branch(), None, Some(intent), window, cx);
        } else {
            self.ready(self.record.project.clone(), intent, window, cx);
        }
    }

    pub(super) fn ready(
        &mut self,
        cwd: PathBuf,
        intent: Intent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = window.focused(cx);
        let foreground = previous.as_ref() == Some(&self.draft_focus(cx));
        match intent {
            Intent::Prompt(text) => return self.submit_in(cwd, text, window, cx),
            Intent::Open(Tool::Run) => {
                let target = self.target();
                self.tools.run.get_or_insert_with(|| {
                    cx.new(|cx| {
                        crate::environment::RunPanel::new(
                            cwd,
                            target,
                            self.environment.clone(),
                            window,
                            cx,
                        )
                    })
                });
                self.tools.active = Some(Tool::Run);
            }
            Intent::Open(Tool::Terminal) => {
                if self.tools.terminal.is_none() {
                    let pane = cx.new(|cx| TerminalPane::new(cwd, window, cx));
                    cx.subscribe_in(&pane, window, |this, _, _: &Closed, w, cx| {
                        this.tools.terminal = None;
                        this.hide_tool(w, cx);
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

    fn hide_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools.active = None;
        self.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn open_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        if self.checkout.preparing.is_some()
            || self.archived()
            || !matches!(self.checkout.page, Page::Chat)
            || self.rename.is_some()
        {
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
            Tool::Run => Some(self.tools.run.as_ref()?.read(cx).focus_handle(cx)),
            Tool::Terminal => Some(self.tools.terminal.as_ref()?.read(cx).focus_handle(cx)),
        }
    }

    pub(super) fn tool_view(&self) -> Option<Div> {
        let panel = div().flex_1().min_h_0().min_w_0().overflow_hidden();
        Some(match self.tools.active? {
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
                    .on_click(cx.listener(|this, _, w, cx| this.hide_tool(w, cx))),
            );
        }
        for (id, title, tool) in [
            ("terminal", "Terminal", Tool::Terminal),
            ("run", "Run", Tool::Run),
        ] {
            bar = bar.child(
                button(id, title)
                    .text_size(px(12.))
                    .h(px(25.))
                    .when(self.tools.active == Some(tool), |b| b.bg(rgb(0x473e64)))
                    .on_click(cx.listener(move |this, _, w, cx| this.open_tool(tool, w, cx))),
            );
        }
        bar
    }
}
