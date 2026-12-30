//! One server terminal per thread. Only the current attachment owns a grid.
//! Leaving the view releases its input channel, never the server process.
use super::{Link, Server, Target as Selection, inspect::Panel};
use crate::{
    terminal::remote::{Input, Remote},
    ui::{self, button},
};
use globe_core::readable::visible;
use gpui::{prelude::*, *};
use t3_client::{
    Command, Error,
    terminal::{Change, Command as Request, Exit, Target, Update},
};

pub(super) struct Session {
    target: Target,
    phase: Phase,
}

enum Phase {
    Attaching(FocusHandle),
    Attached {
        grid: Entity<Remote>,
        process: Process,
        label: String,
        warning: Option<&'static str>,
    },
    Detached,
    // A new connection must observe this session before it can end it.
    Unconfirmed(Option<Error>),
    Closing,
}

enum Process {
    Running { pid: u32, busy: bool },
    ReadOnly(String),
}

impl Process {
    fn exited(exit: Exit) -> Self {
        Self::ReadOnly(match (exit.exit_signal, exit.exit_code) {
            (Some(signal), _) if signal > 0 => format!("Ended by signal {signal}"),
            (_, Some(code)) => format!("Exited with code {code}"),
            _ => "Exited".into(),
        })
    }

    fn snapshot(status: String, pid: Option<u32>, exit: Exit) -> Self {
        match (status.as_str(), pid) {
            ("running", Some(pid)) if pid > 0 => Self::Running { pid, busy: false },
            ("running", _) => Self::ReadOnly("Waiting for the server process".into()),
            ("starting", _) => Self::ReadOnly("Starting".into()),
            ("exited", _) => Self::exited(exit),
            _ => Self::ReadOnly("Terminal unavailable".into()),
        }
    }

    fn status(&self) -> &str {
        match self {
            Self::Running { busy: true, .. } => "Command running",
            Self::Running { .. } => "Running",
            Self::ReadOnly(status) => status,
        }
    }
}

impl Session {
    fn detachable(&self) -> bool {
        matches!(self.phase, Phase::Attached { .. } | Phase::Attaching(_))
    }

    fn can_close(&self) -> bool {
        matches!(self.phase, Phase::Attached { .. } | Phase::Detached)
    }

    fn detach(&mut self, link: Option<&Link>, error: Option<Error>) {
        if let Some(link) = link {
            let _ = link
                .client
                .send(Command::Terminal(Request::Detach(self.target.clone())));
        }
        self.phase = if error.is_none() && self.can_close() {
            Phase::Detached
        } else {
            Phase::Unconfirmed(error)
        };
    }
}

impl Server {
    #[cfg(test)]
    pub(in crate::shell) fn terminal_text(&self, cx: &gpui::App) -> Option<String> {
        let Selection::Thread(id) = self.selected.as_ref()? else {
            return None;
        };
        let session = self.terminals.get(id)?;
        match &session.phase {
            Phase::Attached {
                process: Process::ReadOnly(reason),
                ..
            } => panic!("server terminal stopped before input or output: {reason}"),
            Phase::Attached { grid, .. } => Some(grid.read(cx).visible_text()),
            Phase::Unconfirmed(Some(error)) => panic!("remote terminal failed: {error}"),
            _ => None,
        }
    }

    pub(super) fn detach_terminal(&mut self) {
        if let Some(Selection::Thread(id)) = &self.selected
            && let Some(session) = self.terminals.get_mut(id)
            && session.detachable()
        {
            session.detach(self.link.as_ref(), None);
        }
    }

    pub(super) fn terminal_current(&mut self) {
        if self.link.is_none() {
            for session in self.terminals.values_mut() {
                session.phase = Phase::Unconfirmed(None);
            }
        } else if !self.config.as_ref().is_some_and(|c| c.can_use_terminal) {
            self.detach_terminal();
            if matches!(self.panel, Panel::Terminal) {
                self.panel = Panel::Conversation;
            }
        } else if let Some(Selection::Thread(id)) = &self.selected
            && let Some(session) = self.terminals.get(id)
            && session.detachable()
            && self.checkout().as_ref() != Some(&session.target.checkout)
        {
            self.detach_terminal();
        }
    }

    fn attach_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(checkout) = self.checkout() else {
            return;
        };
        if !matches!(self.panel, Panel::Terminal)
            || !matches!(&self.selected, Some(Selection::Thread(id)) if *id == checkout.thread_id)
            || !self.config.as_ref().is_some_and(|c| c.can_use_terminal)
        {
            return;
        }
        let id = checkout.thread_id.clone();
        let (target, resume) = match self.terminals.get(&id) {
            Some(session)
                if matches!(session.phase, Phase::Detached | Phase::Unconfirmed(_))
                    && session.target.checkout == checkout =>
            {
                (session.target.clone(), true)
            }
            Some(_) => return,
            None => (Target::new(checkout), false),
        };
        if self.send(Command::Terminal(Request::Attach {
            target: target.clone(),
            resume,
            cols: 80,
            rows: 24,
        })) {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            self.terminals.insert(
                id,
                Session {
                    target,
                    phase: Phase::Attaching(focus),
                },
            );
        }
        cx.notify();
    }

    fn close_terminal(&mut self, key: &(String, String), cx: &mut Context<Self>) {
        let (id, terminal) = key;
        if !matches!(&self.selected, Some(Selection::Thread(selected)) if selected == id)
            || !self.config.as_ref().is_some_and(|c| c.can_use_terminal)
        {
            return;
        }
        if let Some(session) = self.terminals.get_mut(id)
            && session.target.id == *terminal
            && session.can_close()
            && let Some(link) = &self.link
        {
            match link
                .client
                .send(Command::Terminal(Request::Close(session.target.clone())))
            {
                Ok(()) => session.phase = Phase::Closing,
                Err(error) => self.problem = Some(error.to_string()),
            }
            cx.notify();
        }
    }

    fn terminal_context(
        &mut self,
        grid: &Entity<Remote>,
        event: &crate::terminal::AddToChat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Selection::Thread(id)) = &self.selected else {
            return;
        };
        if self.background
            || self.reconnecting
            || self.choosing_server
            || self.confirming_disconnect
            || self.management.active()
            || self.repository.is_some()
            || self.editor.is_some()
            || !self
                .config
                .as_ref()
                .is_some_and(|c| c.can_operate && c.can_use_terminal)
            || !matches!(self.panel, Panel::Terminal)
            || !matches!(self.terminals.get(id).map(|s| &s.phase), Some(Phase::Attached {grid: current, ..}) if current == grid)
        {
            return;
        }
        self.draft.update(cx, |draft, cx| {
            let mut value = draft.value().to_string();
            if !value.is_empty() {
                value.push_str("\n\n");
            }
            value.push_str(&event.0);
            value.push('\n');
            let end = value.len();
            draft.set_value(value, window, cx);
            draft.set_selected_range(end..end, cx);
        });
        self.remember(cx);
        self.detach_terminal();
        self.panel = Panel::Conversation;
        self.focus(window, cx);
        cx.notify();
    }

    fn terminal_input(&mut self, grid: Entity<Remote>, input: &Input, cx: &mut Context<Self>) {
        let Some(Selection::Thread(id)) = &self.selected else {
            return;
        };
        let Some(link) = &self.link else { return };
        let Some(session) = self.terminals.get_mut(id) else {
            return;
        };
        let Phase::Attached {
            grid: current,
            process: Process::Running { pid, .. },
            warning,
            ..
        } = &mut session.phase
        else {
            return;
        };
        if !matches!(self.panel, Panel::Terminal) || *current != grid {
            return;
        }
        let target = session.target.clone();
        let command = match input {
            Input::Text(data) => {
                if warning.take().is_some() {
                    cx.notify();
                }
                Request::Write {
                    target,
                    pid: *pid,
                    data: data.clone(),
                }
            }
            Input::Resize { cols, rows } => Request::Resize {
                target,
                cols: *cols,
                rows: *rows,
            },
            Input::Rejected => {
                *warning = Some("Input not sent. Paste a smaller block of UTF-8 text.");
                cx.notify();
                return;
            }
        };
        if let Err(error) = link.client.send(Command::Terminal(command)) {
            session.detach(Some(link), Some(error));
            cx.notify();
        }
    }

    pub(super) fn receive_terminal(
        &mut self,
        update: Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = &update.target.checkout.thread_id;
        let Some(session) = self.terminals.get_mut(id) else {
            return;
        };
        if session.target != update.target {
            return;
        }
        match update.event {
            Change::Closed => {
                self.terminals.remove(id);
            }
            Change::Failed(error)
                if session.detachable() || matches!(session.phase, Phase::Closing) =>
            {
                let current =
                    matches!(&self.selected, Some(Selection::Thread(selected)) if selected == id);
                session.detach(self.link.as_ref().filter(|_| current), Some(error));
            }
            Change::Snapshot {
                history,
                label,
                pid,
                status,
                exit,
            } if session.detachable() => {
                let focused = match &session.phase {
                    Phase::Attaching(focus) => focus.is_focused(window),
                    Phase::Attached { grid, .. } => grid.focus_handle(cx).is_focused(window),
                    _ => false,
                };
                let chat = self.config.as_ref().is_some_and(|c| c.can_operate);
                let grid = cx.new(|cx| Remote::new(&history, cx).with_chat(chat));
                cx.subscribe_in(&grid, window, Self::terminal_context)
                    .detach();
                cx.subscribe(&grid, Self::terminal_input).detach();
                if focused {
                    grid.focus_handle(cx).focus(window, cx);
                }
                session.phase = Phase::Attached {
                    grid,
                    process: Process::snapshot(status, pid, exit),
                    label,
                    warning: None,
                };
            }
            Change::Output(data) => {
                if let Phase::Attached { grid, .. } = &session.phase {
                    grid.update(cx, |grid, _| grid.output(&data));
                }
                return;
            }
            Change::Cleared => {
                if let Phase::Attached { grid, .. } = &session.phase {
                    grid.update(cx, |grid, _| grid.clear());
                }
                return;
            }
            Change::Activity { label, busy } => {
                if let Phase::Attached {
                    label: title,
                    process: Process::Running { busy: active, .. },
                    ..
                } = &mut session.phase
                {
                    *title = label;
                    *active = busy;
                }
            }
            Change::Exited(exit) => {
                if let Phase::Attached { process, .. } = &mut session.phase {
                    *process = Process::exited(exit);
                }
            }
            Change::Snapshot { .. } | Change::Failed(_) => return,
        }
        cx.notify();
    }

    pub(super) fn terminal_panel(&self, id: &str, cx: &Context<Self>) -> Div {
        let checkout = self.checkout();
        let session = self.terminals.get(id);
        let target = session.map(|s| &s.target);
        let path = target.map(|t| &t.checkout).or(checkout.as_ref());
        let moved = path != checkout.as_ref();
        let mut panel = div()
            .size_full()
            .flex()
            .flex_col()
            .px(px(16.))
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(ui::MUTED);
        let mut bar = div()
            .w_full()
            .flex()
            .flex_shrink_0()
            .gap(px(8.))
            .items_center();
        if let Some(Session {
            phase:
                Phase::Attached {
                    grid,
                    process,
                    label,
                    warning,
                },
            ..
        }) = session
        {
            bar = bar
                .child(
                    div()
                        .text_color(ui::TEXT)
                        .child(process.status().to_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(visible(label).into_owned()),
                );
            if let Some(warning) = warning {
                panel = panel.child(div().text_color(ui::WARNING).child(*warning));
            }
            panel = panel.child(
                div()
                    .min_h_0()
                    .flex_1()
                    .overflow_hidden()
                    .child(grid.clone()),
            );
        } else {
            panel = panel.justify_center().items_center();
            let message = match session.map(|s| &s.phase) {
                _ if self.link.is_none() => "Reconnect to manage this server terminal.".to_owned(),
                Some(Phase::Attaching(focus)) => {
                    return panel.child(
                        div()
                            .track_focus(focus)
                            .child("Connecting to the server terminal…"),
                    );
                }
                Some(Phase::Closing) => return panel.child("Closing the server terminal…"),
                _ if moved => "This terminal belongs to an earlier checkout.".into(),
                _ if checkout.is_none() => "No server checkout available.".into(),
                Some(Phase::Unconfirmed(Some(error))) => {
                    format!("{error} Check the session before retrying. Input is never replayed.")
                }
                Some(_) => "Detached. The shell may still be running on the server.".into(),
                None => "Open a shell in this thread’s server checkout.".into(),
            };
            panel = panel.child(div().text_color(ui::TEXT).text_center().child(message));
            if let Some(path) = path {
                panel = panel.child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_ellipsis_middle()
                        .child(visible(&path.cwd).into_owned()),
                );
            }
            bar = bar.justify_center().flex_wrap();
            if let Some(checkout) = checkout.filter(|_| !moved && self.link.is_some()) {
                let label = if session.is_some() {
                    "Reattach"
                } else {
                    "Open terminal"
                };
                bar = bar.child(
                    button("remote-terminal-open", label)
                        .small()
                        .main()
                        .acts_on((
                            (id.to_owned(), target.map(|t| t.id.clone())),
                            (checkout.cwd, checkout.branch),
                        ))
                        .on_click(cx.listener(|s, _, w, cx| s.attach_terminal(w, cx))),
                );
            }
            if let Some(Session {
                phase: Phase::Unconfirmed(_),
                target,
            }) = session
            {
                bar = bar.child(
                    button("remote-terminal-forget", "Forget link")
                        .small()
                        .tip("Forget this terminal without stopping its server process")
                        .acts_on((id.to_owned(), target.id.clone()))
                        .on_click(cx.listener(|s, (id, terminal): &(String, String), _, cx| {
                            if s.terminals.get(id).is_some_and(|session| {
                                session.target.id == *terminal
                                    && matches!(session.phase, Phase::Unconfirmed(_))
                            }) {
                                s.terminals.remove(id);
                                cx.notify();
                            }
                        })),
                );
            }
        }
        if let Some(session) = session.filter(|s| s.can_close()) {
            bar = bar.child(
                button("remote-terminal-close", "Close terminal")
                    .small()
                    .danger()
                    .tip("End this server shell and its running command")
                    .acts_on((id.to_owned(), session.target.id.clone()))
                    .on_click(cx.listener(|s, key, _, cx| s.close_terminal(key, cx))),
            );
        }
        panel.child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Phase, Selection, Server, Session, Target, Update};
    use crate::shell::tests::click;
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_component::Root;
    use t3_client::{Approval, Checkout, Config, Error, Event, Shell, Thread};

    #[gpui::test]
    fn leaving_a_compact_terminal_rejects_late_snapshots_and_preserves_the_thread(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::initialize);
        let (root, w) = cx.add_window_view(|window, cx| {
            let server = cx.new(|cx| Server::new(window, cx));
            Root::new(server, window, cx)
        });
        let server = root.read_with(w, |root, _| {
            root.view().clone().downcast::<Server>().expect("server")
        });
        w.simulate_resize(size(px(620.), px(480.)));
        let id = String::from("one");
        let target = Target::new(Checkout {
            thread_id: id.clone(),
            project_id: "project".into(),
            cwd: "/server/project".into(),
            branch: None,
            worktree: false,
            repository: None,
        });
        w.update(|window, cx| {
            server.update(cx, |s, cx| {
                s.config = Some(Config {
                    environment_id: "fixture".into(),
                    label: "Test".into(),
                    server_version: "test".into(),
                    can_operate: true,
                    can_use_terminal: true,
                    threads: Default::default(),
                    can_upload_images: false,
                    can_upload_files: false,
                    can_upload_answers: false,
                    can_read_files: true,
                    can_write_files: false,
                    can_read_git: false,
                    can_read_issues: false,
                    can_edit_issues: false,
                    can_write_git: false,
                    providers: vec![],
                });
                s.shell = Some(Shell::default());
                s.selected = Some(Selection::Thread(id.clone()));
                s.detail = Some(Thread {
                    id: id.clone(),
                    history: Default::default(),
                    sessions: Default::default(),
                    queue: vec![],
                    messages: vec![],
                    activity: vec![],
                    checkpoints: vec![],
                    questions: vec![],
                    approvals: vec![Approval {
                        id: "approval".into(),
                        prompt: "Inspect this change?".into(),
                        kind: "command".into(),
                        options: vec![],
                    }],
                });
                s.draft.update(cx, |draft, cx| {
                    draft.set_value("keep this draft", window, cx)
                });
                cx.notify();
            });
        });
        w.run_until_parked();
        click(w, "remote-terminal");
        w.run_until_parked();
        assert!(w.debug_bounds("remote-terminal-grid").is_none());
        server.read_with(w, |s, _| assert!(s.terminals.is_empty()));

        let snapshot = || {
            Event::Terminal(Update {
                target: target.clone(),
                event: Change::Snapshot {
                    history: "hello".into(),
                    label: "shell".into(),
                    pid: Some(7),
                    status: "running".into(),
                    exit: Default::default(),
                },
            })
        };
        w.update(|window, cx| {
            server.update(cx, |s, cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                s.terminals.insert(
                    id.clone(),
                    Session {
                        target: target.clone(),
                        phase: Phase::Attaching(focus),
                    },
                );
                s.receive(snapshot(), window, cx);
            });
        });
        w.run_until_parked();
        let grid = w
            .debug_bounds("remote-terminal-grid")
            .expect("visible terminal");
        assert!(grid.size.height > px(60.) && grid.size.width > px(250.));
        let close = w
            .debug_bounds("remote-terminal-close")
            .expect("close control");
        assert!(close.right() <= px(620.) && close.bottom() <= px(480.));
        let old = server.read_with(w, |s, _| {
            let Phase::Attached { grid, .. } = &s.terminals[&id].phase else {
                panic!("expected an attached grid");
            };
            grid.clone()
        });
        let select = if cfg!(target_os = "macos") {
            "secondary-a"
        } else {
            "ctrl-shift-a"
        };
        w.simulate_keystrokes(select);
        w.simulate_keystrokes("shift-f10");
        w.run_until_parked();
        w.simulate_keystrokes("down enter");
        w.run_until_parked();
        let draft = server.read_with(w, |s, cx| s.draft.read(cx).value());
        assert!(
            draft.starts_with("keep this draft\n\nServer terminal line") && draft.contains("hello")
        );
        assert!(w.debug_bounds("remote-terminal-grid").is_none());
        old.update(w, |_, cx| {
            cx.emit(crate::terminal::AddToChat("late".into()))
        });
        w.run_until_parked();
        w.update(|window, cx| server.update(cx, |s, cx| s.receive(snapshot(), window, cx)));
        click(w, "remote-terminal");
        w.run_until_parked();
        assert!(w.debug_bounds("remote-terminal-grid").is_none());
        server.read_with(w, |s, cx| {
            assert_eq!(s.terminals[&id].target, target);
            assert_eq!(s.draft.read(cx).value(), draft);
            assert_eq!(
                s.detail.as_ref().expect("thread").approvals[0].id,
                "approval"
            );
        });
        w.update(|window, cx| {
            server.update(cx, |s, cx| {
                s.receive(Event::Disconnected(Error::Closed), window, cx)
            })
        });
        w.run_until_parked();
        assert!(w.debug_bounds("remote-terminal-close").is_none());
        assert!(w.debug_bounds("remote-terminal-forget").is_some());
        click(w, "remote-terminal-forget");
        w.run_until_parked();
        server.read_with(w, |s, _| assert!(s.terminals.is_empty()));
    }
}
