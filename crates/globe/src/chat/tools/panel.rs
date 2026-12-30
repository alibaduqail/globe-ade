use super::{Chat, Opening, Tab, Tool, Tools};
use crate::{chat::again::Published, press::Subject};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, PartialEq, Eq, gpui::Action)]
#[action(no_json)]
pub(crate) enum PanelAction {
    Toggle,
    New,
    ToggleMaximized,
    Close,
    ReopenClosed,
    ToggleThread,
    ToggleDiff,
    ToggleFiles,
}

impl Subject for Tab {}

impl Tools {
    pub(in crate::chat) fn activate(&mut self, tool: Tool) {
        let previous = if tool == Tool::Diff
            && !matches!(self.active, None | Some(Tool::Launcher | Tool::Diff))
        {
            self.tabs.current().cloned()
        } else {
            None
        };
        self.select(Tab::Tool(tool));
        self.before_review = previous;
    }

    pub(super) fn select(&mut self, tab: Tab) {
        self.before_review = None;
        self.active = Some(tab.tool());
        let index = self.tabs.show(tab);
        self.strip
            .get_or_insert_with(ScrollHandle::new)
            .scroll_to_item(index);
    }
}

impl Chat {
    pub(in crate::chat) fn leave_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools.active = None;
        if let Some(tab) = self.tools.before_review.take() {
            self.select_tab(tab, window, cx);
        }
    }

    pub(crate) fn panel_commands(&self, cx: &App) -> Vec<(&'static str, PanelAction)> {
        use PanelAction::*;
        if !self.can_open_tool(cx) {
            return Vec::new();
        }
        let mut items = vec![
            ("Toggle right panel", Toggle),
            ("New right panel tab", New),
            ("Toggle file picker", ToggleFiles),
        ];
        if !self.narrow {
            let restore = self.tools.active.is_some() && !self.tools.docked;
            items.push((
                if restore {
                    "Restore right panel"
                } else {
                    "Maximize right panel"
                },
                ToggleMaximized,
            ));
        }
        if self.tools.active.is_some() && self.tools.tabs.current().is_some() {
            items.push(("Close selected panel tabs", Close));
        }
        if self.tools.tabs.last_closed().is_some() {
            items.push(("Reopen closed panel tab", ReopenClosed));
        }
        items
    }

    pub(crate) fn panel_action(
        &mut self,
        action: &PanelAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use PanelAction::*;
        if !self.can_open_tool(cx) || self.picker.is_some() || self.bringing() {
            return;
        }
        let active = self.tools.active;
        match action {
            Toggle | ToggleMaximized if active.is_none() => {
                if *action == ToggleMaximized {
                    self.tools.docked = false;
                } else if self.tools.tabs.current().is_none() {
                    self.tools.docked = true;
                }
                self.resume_panel(window, cx);
            }
            Toggle => self.hide_tool(window, cx),
            ToggleMaximized => {
                if !self.narrow {
                    self.tools.docked = !self.tools.docked;
                    self.focus(window, cx);
                    cx.notify();
                }
            }
            New => {
                if active.is_none() {
                    self.tools.docked = true;
                }
                self.show_launcher(window, cx);
            }
            Close if active == Some(Tool::Launcher) => self.dismiss_launcher(window, cx),
            Close => {
                if active.is_some()
                    && let Some(tab) = self.tools.tabs.current().cloned()
                {
                    self.close_tab(&tab, window, cx);
                }
            }
            ReopenClosed => {
                if let Some(tab) = self.tools.tabs.last_closed().cloned() {
                    match tab {
                        Tab::Tool(tool) => self.open_tool(tool, window, cx),
                        Tab::File(path) => self.open_file(path, None, window, cx),
                    }
                }
            }
            ToggleThread => {
                if active.is_some() {
                    self.hide_tool(window, cx);
                    if !self.details_visible() {
                        self.toggle_details(cx);
                    }
                } else {
                    self.toggle_details(cx);
                }
            }
            ToggleFiles | ToggleDiff => {
                let tool = if *action == ToggleFiles {
                    Tool::Files
                } else {
                    Tool::Diff
                };
                if active.is_none() && self.tools.tabs.current().is_none() {
                    self.tools.docked = true;
                }
                self.open_tool(tool, window, cx);
            }
        }
    }

    pub(super) fn show_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opening = None;
        self.tools.tabs.clear_range();
        self.tools.launcher.get_or_insert_with(|| cx.focus_handle());
        self.tools.active = Some(Tool::Launcher);
        self.focus(window, cx);
        cx.notify();
    }

    pub(in crate::chat) fn dismiss_launcher(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tools.tabs.current().is_some() {
            self.resume_panel(window, cx);
        } else {
            self.hide_tool(window, cx);
        }
    }

    fn resume_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tools.tabs.current().cloned() {
            self.select_tab(tab, window, cx);
        } else {
            self.show_launcher(window, cx);
        }
    }

    pub(super) fn select_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_tool(cx) || !self.tools.tabs.open().contains(&tab) {
            return;
        }
        self.opening = None;
        // Only a checkout with a project subfolder can change its effective
        // folder while the thread stays in the same worktree.
        if tab.tool() == Tool::Files
            && self.thread.read(|thread| {
                thread
                    .record()
                    .worktree()
                    .is_some_and(|tree| !tree.subdir.as_os_str().is_empty())
            })
        {
            let opening = match tab {
                Tab::File(path) => Opening::File(path, None),
                Tab::Tool(tool) => Opening::Tool(tool),
            };
            self.tools.active = None;
            self.focus(window, cx);
            return self.open(opening, window, cx);
        }
        if tab == Tab::Tool(Tool::Diff)
            && self.tools.active != Some(Tool::Diff)
            && let Some(review) = &self.tools.review
        {
            review.update(cx, |review, cx| review.resume_in_panel(window, cx));
        }
        self.tools.select(tab);
        if self.tools.active == Some(Tool::Run)
            && let Some(run) = self.tools.run.clone()
        {
            self.hear_run(&run, cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_tab(&mut self, tab: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_tool(cx) {
            return;
        }
        let current = self.tools.tabs.current().cloned();
        let closed = self.tools.tabs.close(tab);
        for tab in &closed {
            if let Tab::File(path) = tab {
                self.tools.previews.remove(path);
            }
        }
        if self.tools.active == Some(Tool::Launcher) {
            cx.notify();
        } else if self.tools.tabs.current().is_none() {
            self.hide_tool(window, cx);
        } else if self.tools.tabs.current() == current.as_ref() {
            cx.notify();
        } else {
            if closed.contains(&Tab::Tool(Tool::GitHub)) {
                cx.emit(Published);
            }
            self.resume_panel(window, cx);
        }
    }

    pub(super) fn terminal_ended(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools.terminal = None;
        self.tools.tabs.forget(&Tab::Tool(Tool::Terminal));
        self.dismiss_launcher(window, cx);
    }
}
