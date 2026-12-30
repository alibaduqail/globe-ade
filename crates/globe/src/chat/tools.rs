use super::{Changed, Chat, Page, again::Published};
use crate::{
    environment::{Lifecycle, Note, RunPanel},
    explorer::Explorer,
    terminal::{TerminalAction, TerminalPane, TerminalRequest},
    ui,
};
use globe_core::{
    git::{Checked, Target, Workspace},
    runtime::repositories::actions::HandoffSetup,
};
use globe_engine::{
    engine::ThreadHandle,
    thread::{Action, Done, Thread},
};
use gpui::{prelude::*, *};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

mod bar;
mod files;
mod panel;
mod tabs;
#[cfg(test)]
mod tests;

pub(crate) use panel::PanelAction;
pub(crate) use tabs::Tool;
use tabs::{Tab, Tabs};

/// What to open once the thread's folder is ready.
pub(super) enum Opening {
    Tool(Tool),
    Terminal(TerminalRequest),
    /// A file, and the line to show.
    File(PathBuf, Option<usize>),
    Changes(Option<Box<globe_engine::thread::TurnChanges>>),
}

#[derive(Default)]
pub(super) struct Tools {
    pub active: Option<Tool>,
    pub docked: bool,
    tabs: Tabs,
    before_review: Option<Tab>,
    launcher: Option<FocusHandle>,
    strip: Option<ScrollHandle>,
    previews: BTreeMap<PathBuf, Entity<Explorer>>,
    github: Option<Entity<crate::github::GitHub>>,
    pub(super) links: Option<super::links::Links>,
    files: Option<Entity<Explorer>>,
    run: Option<Entity<RunPanel>>,
    lifecycle: Option<Entity<Lifecycle>>,
    settled: bool,
    /// What Run has to say while it is not on screen.
    pub note: Option<Note>,
    terminal: Option<Entity<TerminalPane>>,
    /// Changes, with the message and the place that were left there.
    pub review: Option<Entity<crate::review::Review>>,
}

impl Tools {
    pub(super) fn move_terminal(&self, window: &mut Window, cx: &mut App) {
        if let Some(pane) = &self.terminal {
            pane.update(cx, |pane, cx| pane.move_window(window, cx));
        }
    }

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

    pub(super) fn files(&self) -> Option<Entity<Explorer>> {
        match self.tabs.current()? {
            Tab::File(path) => self.previews.get(path).cloned(),
            Tab::Tool(Tool::Files) => self.files.clone(),
            _ => None,
        }
    }

    /// Whether something was opened here, so that an empty thread isn't dropped.
    pub fn in_use(&self) -> bool {
        !self.tabs.open().is_empty()
            || self.terminal.is_some()
            || self.run.is_some()
            || self.note.is_some()
            || self.links.is_some()
            || self.review.is_some()
            || self.github.is_some()
    }

    /// Whether a process runs here or an edit isn't saved, so that the thread
    /// doesn't settle by itself.
    pub(super) fn at_work(&self, cx: &App) -> bool {
        let runs = |run: &Entity<RunPanel>| run.read(cx).in_use(cx);
        self.terminal.is_some()
            || self.run.as_ref().is_some_and(runs)
            || self.lifecycle.as_ref().is_some_and(|p| p.read(cx).busy(cx))
    }
}

pub(crate) struct SidebarActivity {
    pub terminal: bool,
    pub branch: bool,
    pub pull: Option<u64>,
    pub issues: usize,
    pub running_for: Option<String>,
}

impl Chat {
    pub(crate) fn sidebar_activity(&self) -> SidebarActivity {
        use globe_engine::links::Kind;
        self.thread.read(|thread| {
            let links = thread.links();
            let parent = thread.record().delegated_by();
            SidebarActivity {
                terminal: self.tools.terminal.is_some()
                    || matches!(self.tools.note, Some(Note::Running(_))),
                branch: thread.branch_name().is_some(),
                pull: links
                    .iter()
                    .find(|link| link.kind == Kind::Pull)
                    .map(|link| link.number)
                    .or_else(|| thread.summary().pull.map(|pull| pull.number)),
                issues: links.iter().filter(|link| link.kind == Kind::Issue).count(),
                running_for: parent
                    .filter(|_| thread.open() && thread.at_work())
                    .map(str::to_owned),
            }
        })
    }

    pub(crate) fn editable_files(&self) -> Option<Entity<Explorer>> {
        if self.tools.active != Some(Tool::Files) || !matches!(self.page, Page::Chat) {
            return None;
        }
        self.tools.files()
    }

    /// Both the button and the final handoff check the preview's checkout.
    pub(crate) fn edit_workspace(&self) -> Result<(ThreadHandle, Workspace), &'static str> {
        if self.behind {
            return Err("Select this pane to edit its files.");
        }
        if self.picker.is_some() || self.rename.is_some() || self.bringing() {
            return Err("Finish the open dialog before editing a file.");
        }
        if self.opening.is_some() || self.branching || self.thread.moved_unheard() {
            return Err("Wait for the workspace to finish opening.");
        }
        if !self.thread.engine().caught_up() {
            return Err("Wait for the local engine to reconnect.");
        }
        let workspace = self
            .thread
            .read_open(|thread| {
                if thread.preparing().is_some() || thread.pending().is_some() {
                    return Err("Wait for the thread to finish preparing.");
                }
                // Use the known state here. The checked path comparison runs
                // with the file read off the UI thread.
                if thread.can_branch() && thread.repository() {
                    return Err(
                        "Reopen Files in the new worktree, or choose Local to edit this project.",
                    );
                }
                thread
                    .workspace()
                    .ok_or("The workspace changed. Reopen Files to edit here.")
            })
            .ok_or("This thread is closed.")??;
        Ok((self.thread.clone(), workspace))
    }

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
            Opening::Changes(turn) => return self.show_review(turn.map(|t| *t), window, cx),
            Opening::File(path, line) => self.show_files(cwd, Some((path, line)), window, cx),
            Opening::Tool(Tool::Files) => self.show_files(cwd, None, window, cx),
            Opening::Tool(Tool::Launcher) => return self.show_launcher(window, cx),
            Opening::Tool(Tool::Diff) => return self.show_review(None, window, cx),
            Opening::Tool(Tool::Links) => return self.show_links(window, cx),
            Opening::Tool(Tool::GitHub) => {
                let Some(target) = self.thread.read(Thread::target) else {
                    let why = "Open GitHub from a thread that has its own copy of the project.";
                    let _ = self.thread.desk(Action::Report(why.into()));
                    cx.notify();
                    return;
                };
                if let Err(reason) = self.show_github(Workspace::Worktree(target), None, window, cx)
                {
                    let _ = self.thread.desk(Action::Report(reason.into()));
                }
            }
            Opening::Tool(Tool::Run) => {
                let Some(panel) = self.run_panel(window, cx) else {
                    return;
                };
                self.tools.activate(Tool::Run);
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
                    Self::subscribe_here(
                        cx,
                        &pane,
                        window,
                        |chat, pane, event: &crate::terminal::AddToChat, w, cx| {
                            if chat.tools.terminal.as_ref() != Some(pane)
                                || chat.tools.active != Some(Tool::Terminal)
                            {
                                return;
                            }
                            chat.append_draft(&event.0, w, cx);
                            if chat.beside() {
                                chat.focus_draft(w, cx);
                            } else {
                                chat.hide_tool(w, cx);
                            }
                        },
                    )
                    .detach();
                    Self::subscribe_here(
                        cx,
                        &pane,
                        window,
                        |chat, pane, request: &TerminalRequest, w, cx| {
                            if chat.tools.terminal.as_ref() != Some(pane)
                                || chat.tools.active != Some(Tool::Terminal)
                            {
                                return;
                            }
                            if request.action == TerminalAction::End {
                                chat.terminal_ended(w, cx);
                            } else if chat.can_open_tool(cx) {
                                chat.tools.active = None;
                                chat.focus(w, cx);
                                chat.open(Opening::Terminal(*request), w, cx);
                            }
                        },
                    )
                    .detach();
                    Self::subscribe_here(
                        cx,
                        &pane,
                        window,
                        |chat, pane, file: &crate::live::OpenFile, w, cx| {
                            if chat.tools.terminal.as_ref() == Some(pane)
                                && chat.tools.active == Some(Tool::Terminal)
                            {
                                chat.open_file(file.path.clone(), file.line, w, cx);
                            }
                        },
                    )
                    .detach();
                    self.tools.terminal = Some(pane);
                }
                self.tools.activate(Tool::Terminal);
            }
            Opening::Terminal(request) => {
                let Some(pane) = &self.tools.terminal else {
                    return;
                };
                if pane.entity_id() != request.pane {
                    return;
                }
                pane.update(cx, |pane, cx| pane.launch(cwd, request, window, cx));
                self.tools.activate(Tool::Terminal);
            }
        }
        if foreground {
            self.focus(window, cx);
        } else if let Some(handle) = previous {
            handle.focus(window, cx);
        }

        cx.notify();
    }

    fn show_github(
        &mut self,
        workspace: Workspace,
        pull: Option<(String, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if let Some(view) = &self.tools.github
            && (pull.is_some() || view.read(cx).workspace() != &workspace)
        {
            if !view.read(cx).can_change_repository(cx) {
                return Err(
                    "Finish or clear your pull request draft before changing repositories.",
                );
            }
            self.tools.github = None;
        }
        if let Some(view) = &self.tools.github {
            view.update(cx, |view, cx| view.refresh(cx));
        } else {
            let title = self.thread.read(|thread| thread.record().title.clone());
            let view = cx.new(|cx| {
                crate::github::GitHub::new(self.thread.clone(), workspace, &title, pull, window, cx)
            });
            Self::subscribe_here(
                cx,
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
        self.tools.activate(Tool::GitHub);
        Ok(())
    }

    pub(crate) fn repository_pull_request(
        &mut self,
        workspace: Workspace,
        pull: Option<(String, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        self.repository_ready(cx)?;
        self.show_github(workspace, pull, window, cx)?;
        self.picker = None;
        self.hold();
        self.focus(window, cx);
        cx.notify();
        Ok(())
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
            if let Some(actions) = &self.tools.lifecycle {
                panel.update(cx, |panel, cx| panel.attach_actions(actions.clone(), cx));
            }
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
        self.hear_commands(cx);
    }

    fn hear_commands(&mut self, cx: &mut Context<Self>) {
        let note = self
            .tools
            .lifecycle
            .as_ref()
            .and_then(|a| a.read(cx).note(cx))
            .or_else(|| self.tools.run.as_ref().and_then(|p| p.read(cx).note(cx)));
        if self.tools.note != note {
            self.tools.note = note;
            cx.emit(Changed);
            cx.notify();
        }
    }

    fn lifecycle(&mut self, cx: &mut Context<Self>) -> Option<Entity<Lifecycle>> {
        if self.tools.lifecycle.is_none() && !self.environment.read(cx).automatic.is_empty() {
            let (target, store) = self.thread.read(|t| {
                let Workspace::Worktree(target) = t.workspace()? else {
                    return None;
                };
                Some((target, t.action_store()?))
            })?;
            let actions = cx.new(|cx| Lifecycle::new(target, store, self.environment.clone(), cx));
            cx.observe(&actions, |chat, actions, cx| {
                if chat.tools.lifecycle.as_ref() == Some(&actions) {
                    chat.hear_commands(cx);
                }
            })
            .detach();
            if let Some(panel) = &self.tools.run {
                panel.update(cx, |panel, cx| panel.attach_actions(actions.clone(), cx));
            }
            self.tools.lifecycle = Some(actions);
        }
        self.tools.lifecycle.clone()
    }

    pub(crate) fn queue_handoff_setup(
        &mut self,
        target: &Target,
        plan: Arc<HandoffSetup>,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        let actions = self
            .lifecycle(cx)
            .ok_or("Worktree setup is no longer available.")?;
        let count = actions.update(cx, |actions, cx| {
            actions.handoff(target, plan, self.thread.clone(), cx)
        })?;
        self.hear_commands(cx);
        Ok(count)
    }

    pub(super) fn sync_settlement(&mut self, local: bool, cx: &mut Context<Self>) {
        let settled = self.thread.settled();
        if settled == self.tools.settled {
            if let Some(actions) = &self.tools.lifecycle
                && actions.read(cx).is_handoff()
            {
                actions.update(cx, |a, cx| a.check_handoff(cx));
            }
            return;
        }
        self.tools.settled = settled;
        if settled && let Some(panel) = &self.tools.run {
            panel.update(cx, |panel, cx| panel.stop_on_settle(cx));
        }
        let actions = if settled && local {
            self.lifecycle(cx)
        } else {
            self.tools.lifecycle.clone()
        };
        if let Some(actions) = actions {
            actions.update(cx, |actions, cx| actions.settle(settled, local, cx));
            self.hear_commands(cx);
        }
    }

    pub(crate) fn repository_actions(
        &mut self,
        workspace: Workspace,
        review: Option<(
            crate::environment::project_config::Script,
            crate::shell::ScriptGuard,
        )>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        self.repository_ready(cx)?;
        let panel = self
            .run_panel(window, cx)
            .ok_or("This workspace is unavailable.")?;
        panel.update(cx, |panel, cx| panel.show_actions(workspace, review, cx))?;
        self.picker = None;
        self.tools.activate(Tool::Run);
        self.hear_run(&panel, cx);
        self.hold();
        self.focus(window, cx);
        cx.notify();
        Ok(())
    }

    /// Runs Setup in the worktree the thread just moved to, if the space says so.
    /// When that is no news any more, it only offers to.
    pub(super) fn set_up_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let missed =
            std::mem::take(&mut self.moved_unseen) || !self.thread.read(Thread::direct_checkout);
        if self
            .tools
            .lifecycle
            .as_ref()
            .is_some_and(|a| a.read(cx).is_handoff())
        {
            self.hear_commands(cx);
            return;
        }
        if !missed && let Some(actions) = self.lifecycle(cx) {
            actions.update(cx, |actions, cx| actions.created(cx));
            self.hear_commands(cx);
        }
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
    pub fn settle_if_idle(&mut self, now_ms: u64, cx: &mut Context<Self>) -> bool {
        let in_use = self.tools.terminal.is_some()
            || self
                .tools
                .run
                .as_ref()
                .is_some_and(|p| p.read(cx).keeps_open(cx))
            || self
                .tools
                .lifecycle
                .as_ref()
                .is_some_and(|p| p.read(cx).keeps_open(cx));
        let settle = Action::SettleIfIdle { now_ms, in_use };
        let settled = self.thread.desk(settle) == Ok(Done::Yes);
        if settled {
            self.sync_settlement(self.shown.is_some(), cx);
        }
        settled
    }

    pub(crate) fn append_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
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
        cx.notify();
        if matches!(self.page, Page::TurnMap(_)) {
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
        self.opening = None;
        let leaving = self.tools.active.take();
        if leaving == Some(Tool::Diff) {
            self.look_at_folders(cx);
        }
        if matches!(leaving, Some(Tool::GitHub | Tool::Diff)) {
            cx.emit(Published);
        }
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self
            .tool_focus(cx)
            .is_some_and(|focus| focus.contains_focused(window, cx));
        // The desktop request can beat the move notice for this same checkout.
        let lifecycle = self
            .tools
            .lifecycle
            .take()
            .filter(|a| a.read(cx).handoff_for(&self.thread));
        self.tools = Tools {
            lifecycle,
            ..Tools::default()
        };
        if focused {
            self.focus(window, cx);
        }
    }

    pub(crate) fn supports_github(&self) -> bool {
        self.tools.github.is_some()
            || self.thread.read(|thread| {
                thread.record().worktree().is_some() || thread.repository() && thread.can_branch()
            })
    }

    /// Whether Changes has something to look at.
    pub(crate) fn reviewable(&self) -> bool {
        self.tools.review.is_some() || self.thread.read(Thread::reviewable)
    }

    pub(crate) fn can_leave_repository(&self, path: &Path, cx: &App) -> Result<(), &'static str> {
        if let Some(review) = &self.tools.review {
            let review = review.read(cx);
            if review.workspace().path() == path
                && (review.busy() || review.has_commit_message(cx) || self.comments.count > 0)
            {
                return Err("Finish the review and save or clear its message and comments first.");
            }
        }
        if let Some(view) = &self.tools.github {
            let view = view.read(cx);
            if view.workspace().path() == path && !view.can_change_repository(cx) {
                return Err("Finish or clear the pull request draft for this repository first.");
            }
        }
        if let Some(panel) = &self.tools.run {
            let panel = panel.read(cx);
            if panel.runs_in(path) && panel.in_use(cx) {
                return Err("Finish the script or save pending changes in Run first.");
            }
        }
        Ok(())
    }

    pub(crate) fn leave_repository(&mut self, path: &Path, cx: &mut Context<Self>) {
        let selected =
            |scope: &Workspace| matches!(scope, Workspace::Repository(_)) && scope.path() == path;
        if self
            .tools
            .review
            .as_ref()
            .is_some_and(|r| selected(r.read(cx).workspace()))
        {
            if self.tools.active == Some(Tool::Diff) {
                self.tools.active = None;
            }
            self.tools.tabs.forget(&Tab::Tool(Tool::Diff));
            self.tools.review = None;
            self.comments = Default::default();
            cx.notify();
        }
        if self
            .tools
            .github
            .as_ref()
            .is_some_and(|v| selected(v.read(cx).workspace()))
        {
            if self.tools.active == Some(Tool::GitHub) {
                self.tools.active = None;
                cx.emit(Published);
            }
            self.tools.tabs.forget(&Tab::Tool(Tool::GitHub));
            self.tools.github = None;
            cx.notify();
        }
        if let Some(panel) = &self.tools.run
            && panel.read(cx).runs_in(path)
        {
            panel.update(cx, |panel, cx| panel.clear_repository_actions(cx));
        }
    }

    pub(crate) fn repository_ready(&self, cx: &App) -> Result<(), &'static str> {
        if !self.can_open_tool(cx)
            || self.opening.is_some()
            || self.bringing()
            || self.thread.busy()
            || self.thread.moved_unheard()
            || self.branching
            || !self.thread.engine().caught_up()
            || !self
                .thread
                .read_open(|thread| thread.workspace().is_some())
                .unwrap_or(false)
        {
            return Err("Wait for the current thread and its workspace to be ready.");
        }
        Ok(())
    }

    pub(crate) fn can_open_tool(&self, cx: &App) -> bool {
        self.thread.preparing().is_none()
            && matches!(self.page, Page::Chat)
            && self.rename.is_none()
            && !self
                .tools
                .review
                .as_ref()
                .is_some_and(|review| review.read(cx).busy())
    }

    pub(in crate::chat) fn pending_tool_edit(&self, cx: &App) -> Option<&'static str> {
        if self
            .tools
            .review
            .as_ref()
            .is_some_and(|review| review.read(cx).busy())
        {
            return Some("Wait for the Git operation to finish before switching.");
        }
        if self
            .tools
            .github
            .as_ref()
            .is_some_and(|view| !view.read(cx).can_change_repository(cx))
        {
            return Some("Finish or clear the pull request draft before switching.");
        }
        if self
            .tools
            .links
            .as_ref()
            .is_some_and(|links| !links.input.read(cx).value().trim().is_empty())
        {
            return Some("Add or clear the URL in Linked items before switching.");
        }
        None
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
        if self.tools.active == Some(tool) && self.tools.tabs.current() == Some(&Tab::Tool(tool)) {
            return self.hide_tool(window, cx);
        }
        self.picker = None;
        self.hold();
        if tool == Tool::Diff {
            return self.open_review(window, cx);
        }
        if tool == Tool::Launcher {
            return self.show_launcher(window, cx);
        }
        if tool == Tool::Links {
            return self.show_links(window, cx);
        }
        if tool == Tool::GitHub
            && let Some(view) = &self.tools.github
            && matches!(view.read(cx).workspace(), Workspace::Repository(_))
        {
            view.update(cx, |view, cx| view.refresh(cx));
            self.tools.activate(tool);
            self.focus(window, cx);
            cx.notify();
            return;
        }
        // Showing retained sessions starts nothing. Even after a failed
        // workspace check the user can still end the original shells.
        if tool == Tool::Terminal && self.tools.terminal.is_some() {
            self.tools.activate(tool);
            self.focus(window, cx);
            cx.notify();
            return;
        }
        self.tools.active = None;
        self.focus(window, cx);
        self.open(Opening::Tool(tool), window, cx);
    }

    pub(super) fn tool_focus(&self, cx: &App) -> Option<FocusHandle> {
        match self.tools.active? {
            Tool::Links => Some(self.tools.links.as_ref()?.input.focus_handle(cx)),
            Tool::GitHub => Some(self.tools.github.as_ref()?.read(cx).focus_handle()),
            Tool::Launcher => self.tools.launcher.clone(),
            Tool::Diff => Some(self.tools.review.as_ref()?.read(cx).focus_handle(cx)),
            Tool::Files => Some(self.tools.files()?.read(cx).focus_handle(cx)),
            Tool::Run => Some(self.tools.run.as_ref()?.read(cx).focus_handle(cx)),
            Tool::Terminal => Some(self.tools.terminal.as_ref()?.read(cx).focus_handle(cx)),
        }
    }

    pub(super) fn tool_view(&self, cx: &Context<Self>) -> Option<Div> {
        let panel = div().flex_1().min_h_0().min_w_0().overflow_hidden();
        Some(match self.tools.active? {
            Tool::Links => panel.child(self.linked_items(cx)?),
            Tool::GitHub => panel.child(self.tools.github.clone()?),
            Tool::Launcher => panel.child(self.launcher(cx)),
            Tool::Diff => panel.child(self.tools.review.clone()?),
            Tool::Files => panel.child(ui::reading(self.tools.files()?)),
            Tool::Run => panel.child(self.tools.run.clone()?),
            Tool::Terminal => panel.child(self.tools.terminal.clone()?),
        })
    }
}
