use super::{Changed, Chat, Page, again::Published};
use crate::{
    environment::{Note, RunPanel},
    press::Fixed,
    terminal::{TerminalAction, TerminalPane},
    ui::{self, button},
};
use globe_core::git::Checked;
use globe_engine::thread::{Action, Done, Thread};
use gpui::{prelude::*, *};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Terminal,
    Run,
    Files,
    GitHub,
}

/// What to open once the thread's folder is ready.
pub(super) enum Opening {
    Tool(Tool),
    /// A file, and the line to show.
    File(PathBuf, Option<usize>),
    Changes,
}

#[derive(Default)]
pub(super) struct Tools {
    pub active: Option<Tool>,
    pub docked: bool,
    github: Option<Entity<crate::github::GitHub>>,
    files: Option<Entity<crate::explorer::Explorer>>,
    run: Option<Entity<RunPanel>>,
    /// What Run has to say while it is not on screen.
    pub note: Option<Note>,
    terminal: Option<Entity<TerminalPane>>,
    /// Changes, with the message and the place that were left there.
    pub review: Option<Entity<crate::review::Review>>,
}

impl Tools {
    pub(super) fn terminal_focused(&self, window: &Window, cx: &App) -> bool {
        match self.active {
            Some(Tool::Terminal) => self
                .terminal
                .as_ref()
                .is_some_and(|pane| pane.read(cx).focus_handle(cx).contains_focused(window, cx)),
            Some(Tool::Run) => self
                .run
                .as_ref()
                .is_some_and(|panel| panel.read(cx).output_focused(window, cx)),
            _ => false,
        }
    }

    pub(super) fn files(&self) -> Option<Entity<crate::explorer::Explorer>> {
        self.files.clone()
    }

    /// Whether something was opened here, so that an empty thread isn't dropped.
    pub fn in_use(&self) -> bool {
        self.terminal.is_some() || self.run.is_some()
    }

    /// Whether a process runs here or an edit isn't saved, so that the thread
    /// doesn't settle by itself.
    fn at_work(&self, cx: &App) -> bool {
        let runs = |run: &Entity<RunPanel>| run.read(cx).in_use(cx);
        self.terminal.is_some() || self.run.as_ref().is_some_and(runs)
    }
}

impl Chat {
    /// Opens once the thread's folder is ready, which may take a worktree step.
    pub(super) fn open(&mut self, opening: Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.opening = Some(opening);
        let _ = self.thread.desk(Action::OpenFolder);
        self.hear(window, cx);
    }

    pub(super) fn ready(
        &mut self,
        cwd: Checked,
        opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = window.focused(cx);
        let foreground = previous.as_ref() == Some(&self.draft_focus(window, cx));
        match opening {
            Opening::Changes => return self.show_review(window, cx),
            Opening::File(path, line) => {
                self.ready(cwd, Opening::Tool(Tool::Files), window, cx);
                if let Some(view) = &self.tools.files {
                    view.update(cx, |view, cx| match line {
                        Some(line) => view.open_at(path, line, cx),
                        None => view.open(path, cx),
                    });
                }
            }
            Opening::Tool(Tool::GitHub) => {
                let Some(target) = self.thread.read(Thread::target) else {
                    let why = "Open GitHub from a thread that has its own copy of the project.";
                    let _ = self.thread.desk(Action::Report(why.into()));
                    cx.notify();
                    return;
                };
                if let Some(view) = &self.tools.github {
                    view.update(cx, |view, cx| view.refresh(cx));
                } else {
                    let title = self.thread.read(|thread| thread.record().title.clone());
                    let view = cx.new(|cx| crate::github::GitHub::new(target, &title, window, cx));
                    cx.subscribe_in(
                        &view,
                        window,
                        |chat, _, event: &crate::github::Address, w, cx| {
                            chat.append_draft(&event.0, w, cx);
                            if chat.beside() {
                                chat.focus_draft(w, cx);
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
            Opening::Tool(Tool::Files) => {
                // A missing project subfolder can cause an earlier visit to
                // open the repository root. Reuse only the checked directory.
                let cwd = cwd.into_path();
                if self
                    .tools
                    .files
                    .as_ref()
                    .is_none_or(|view| view.read(cx).root() != cwd)
                {
                    let project = self.thread.read(|thread| thread.record().project.clone());
                    let name = project.file_name().unwrap_or(project.as_os_str());
                    let name = name.to_string_lossy().into_owned();
                    let files = cx.new(|cx| crate::explorer::Explorer::new(cwd, name, window, cx));
                    cx.subscribe_in(
                        &files,
                        window,
                        |chat, _, event: &crate::explorer::Attach, w, cx| {
                            chat.append_draft(&crate::files::mention(&event.0), w, cx);
                            if chat.beside() {
                                chat.focus_draft(w, cx);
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
            Opening::Tool(Tool::Run) => {
                let Some(panel) = self.run_panel(window, cx) else {
                    return;
                };
                self.tools.active = Some(Tool::Run);
                self.hear_run(&panel, cx);
            }
            Opening::Tool(Tool::Terminal) => {
                if self.tools.terminal.is_none() {
                    let copy_of = self.thread.read(|thread| {
                        let record = thread.record();
                        let name = record.project.file_name()?.to_string_lossy();
                        let name = name.into_owned();
                        record.worktree().map(|_| name.into())
                    });
                    let pane = cx.new(|cx| TerminalPane::new(cwd, copy_of, window, cx));
                    cx.subscribe_in(&pane, window, |chat, _, action, w, cx| match action {
                        TerminalAction::End => {
                            chat.tools.terminal = None;
                            chat.hide_tool(w, cx);
                        }
                        TerminalAction::Restart => {
                            if chat.can_open_tool(cx) {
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

    fn run_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<RunPanel>> {
        if self.tools.run.is_none() {
            let workspace = self.thread.read(Thread::workspace)?;
            let environment = self.environment.clone();
            let panel = cx.new(|cx| RunPanel::new(workspace, environment, window, cx));
            cx.observe(&panel, |chat, panel, cx| {
                // A panel of a folder the thread has left has nothing to say.
                if chat.tools.run.as_ref() == Some(&panel) {
                    chat.hear_run(&panel, cx);
                }
            })
            .detach();
            self.tools.run = Some(panel);
        }
        self.tools.run.clone()
    }

    fn hear_run(&mut self, panel: &Entity<RunPanel>, cx: &mut Context<Self>) {
        if self.tools.active == Some(Tool::Run) {
            panel.update(cx, |panel, _| panel.seen());
        }
        let note = panel.read(cx).note(cx);
        if self.tools.note != note {
            self.tools.note = note;
            cx.emit(Changed);
            cx.notify();
        }
    }

    /// Runs Setup in the worktree the thread just moved to, if the space says so.
    /// When that is no news any more, it only offers to.
    pub(super) fn set_up_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let missed = std::mem::take(&mut self.moved_unseen);
        if self.environment.read(cx).setup_worktrees
            && let Some(panel) = self.run_panel(window, cx)
        {
            panel.update(cx, |panel, cx| match missed {
                true => panel.offer_setup(cx),
                false => panel.set_up_worktree(cx),
            });
        }
    }

    /// Settles a chat that has been idle. Returns whether it did, because only
    /// the shell knows if the thread's row is on screen.
    pub fn settle_if_idle(&mut self, now_ms: u64, cx: &App) -> bool {
        let in_use = self.tools.at_work(cx);
        let settle = Action::SettleIfIdle { now_ms, in_use };
        self.thread.desk(settle) == Ok(Done::Yes)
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

    /// Whether a tool leaves the conversation in view.
    pub(super) fn beside(&self) -> bool {
        self.tools.docked && !self.narrow
    }

    /// Sees how wide the pane is, for the next frame.
    pub(super) fn measure(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (chat, was) = (cx.entity().downgrade(), self.narrow);
        canvas(
            move |bounds, window, cx| {
                let narrow = bounds.size.width < crate::split::BOTH;
                if narrow != was {
                    window.defer(cx, move |window, cx| {
                        let _ = chat.update(cx, |chat, cx| chat.set_narrow(narrow, window, cx));
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    fn set_narrow(&mut self, narrow: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.narrow = narrow;
        if matches!(self.page, Page::TurnMap(_)) {
            cx.notify();
            return;
        }
        // The tool would cover them, and they keep the keyboard.
        if narrow && (self.rename.is_some() || self.picker.is_some()) {
            self.show_conversation();
            cx.notify();
        }
        if !self.tools.docked || self.tools.active.is_none() {
            return;
        }
        // The tool covers the composer now, and nobody can see what is typed there.
        let shown = self.shown.as_ref();
        let hidden = shown.is_some_and(|shown| shown.draft.focus_handle(cx).is_focused(window));
        if narrow && hidden {
            self.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn hide_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.active.take() == Some(Tool::GitHub) {
            cx.emit(Published);
        }
        self.tools.docked = false;
        self.focus(window, cx);
        cx.notify();
    }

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
        self.thread.read(|thread| {
            thread.record().worktree().is_some() || thread.repository() && thread.can_branch()
        })
    }

    /// Whether Changes has something to look at.
    pub(crate) fn reviewable(&self) -> bool {
        self.thread.read(Thread::reviewable)
    }

    pub(crate) fn can_open_tool(&self, cx: &App) -> bool {
        self.thread.preparing().is_none()
            && (matches!(self.page, Page::Chat) || self.reviewing(cx))
            && self.rename.is_none()
    }

    /// Goes from Changes to the page that tools open on.
    fn leave_review(&mut self) -> bool {
        let reviewing = matches!(self.page, Page::Review(_));
        if reviewing {
            self.page = Page::Chat;
        }
        reviewing
    }

    pub(crate) fn open_file(
        &mut self,
        path: PathBuf,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_tool(cx) {
            return;
        }
        self.leave_review();
        self.picker = None;
        self.hold();
        self.tools.active = None;
        self.focus(window, cx);
        self.open(Opening::File(path, line), window, cx);
    }

    pub(crate) fn open_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_tool(cx) {
            return;
        }
        // From Changes the key means this tool, also when it was left open below.
        if !self.leave_review() && self.tools.active == Some(tool) {
            return self.hide_tool(window, cx);
        }
        self.picker = None;
        self.hold();
        self.tools.active = None;
        self.focus(window, cx);
        self.open(Opening::Tool(tool), window, cx);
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
            Tool::Files => panel.child(ui::reading(self.tools.files.clone()?)),
            Tool::Run => panel.child(self.tools.run.clone()?),
            Tool::Terminal => panel.child(self.tools.terminal.clone()?),
        })
    }

    pub(super) fn tool_bar(&self, cx: &mut Context<Self>) -> Div {
        let mut bar = div()
            .debug_selector(|| "tool-bar".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .px(px(14.))
            .h(ui::HEADER)
            .gap(px(4.))
            .border_b_1()
            .border_color(ui::BORDER);
        if self.tools.active.is_some() {
            // The chat is there already, so there is no way back to it.
            let (title, name) = match self.beside() {
                true => ("Close", "Close this tool"),
                false => ("‹ Chat", "Back to chat"),
            };
            bar = bar.child(
                button("tool-back", title)
                    .small()
                    .name(name)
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
                    .small()
                    .selected(self.tools.active == Some(tool))
                    .acts_on(Fixed)
                    .on_click(cx.listener(move |this, _, w, cx| this.open_tool(tool, w, cx))),
            );
        }
        if self.tools.active.is_some() {
            let title = if self.tools.docked { "Expand" } else { "Split" };
            bar = bar.child(div().flex_1()).child(
                button("tool-split", title)
                    .small()
                    .when(self.narrow, |split| {
                        split.off(
                            "There is no room for both. Make the window wider, or hide the sidebar",
                        )
                    })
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
            assert!(chat.thread.record().session.turns().is_empty());
        });
    }
}
