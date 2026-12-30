use super::*;
use std::{ffi::OsStr, path::Path};

impl Program {
    fn interactive(folder: &Path, configured: Option<&OsStr>) -> Result<Self, String> {
        const INVALID: &str = "Set T3CODE_TERMINAL_SHELL to an executable name or absolute path without quotes or arguments.";
        let name = configured
            .unwrap_or_default()
            .to_str()
            .ok_or(INVALID)?
            .trim();
        let path = if name.is_empty() {
            if cfg!(test) {
                PathBuf::from("/bin/sh")
            } else {
                login_shell::program()
            }
        } else {
            if name.contains(['"', '\'']) || name.chars().any(char::is_control) {
                return Err(INVALID.into());
            }
            let path = if Path::new(name).is_absolute() {
                PathBuf::from(name)
            } else {
                if name.starts_with('-') || name.contains('/') || name.contains(char::is_whitespace)
                {
                    return Err(INVALID.into());
                }
                login_shell::find(name).ok_or(INVALID)?
            };
            if !path.is_file() || rustix::fs::access(&path, rustix::fs::Access::EXEC_OK).is_err() {
                return Err(INVALID.into());
            }
            path
        };
        let mut variables = Vec::new();
        if path.file_name().is_some_and(|name| name == "fish")
            && std::env::var_os("fish_features").is_none()
        {
            variables.push(("fish_features".into(), "no-query-term".into()));
        }
        Ok(Self {
            path: path.into_os_string().into_string().map_err(|_| INVALID)?,
            args: vec!["-l".into()],
            folder: folder.to_owned(),
            variables,
        })
    }
}

impl Session {
    fn new(
        number: Serial,
        cwd: Checked,
        window: &mut Window,
        cx: &mut Context<TerminalPane>,
    ) -> Self {
        let cwd = cwd.into_path();
        let configured = if cfg!(test) {
            None
        } else {
            std::env::var_os("T3CODE_TERMINAL_SHELL")
        };
        let terminal = Program::interactive(&cwd, configured.as_deref()).and_then(|program| {
            let path = program.path.clone();
            Terminal::shell(program, style(ui::CARD, cx), cx)
                .map(|(term, shell)| (term, Some(shell)))
                .map_err(|error| format!("Could not start {path}. {error}"))
        });
        let focus = match &terminal {
            Ok((term, _)) => {
                cx.observe_in(term, window, move |pane, term, window, cx| {
                    if !term.read(cx).is_alive() {
                        pane.exited(number, &term, window, cx);
                    }
                })
                .detach();
                term.read(cx).focus_handle()
            }
            Err(_) => cx.focus_handle(),
        };
        let focused = Self::on_focus(number, &focus, window, cx);
        Self {
            number,
            cwd,
            terminal,
            focus,
            _focused: focused,
        }
    }

    fn on_focus(
        number: Serial,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<TerminalPane>,
    ) -> Subscription {
        cx.on_focus(focus, window, move |pane, _, cx| {
            if pane.active().number != number
                && let Some(at) = pane.locate(number)
            {
                pane.select(at, cx);
            }
        })
    }

    pub(super) fn screen(&self) -> Option<&Entity<Terminal>> {
        self.terminal.as_ref().ok().map(|(term, _)| term)
    }

    pub(super) fn exited(&self, cx: &App) -> bool {
        self.screen().is_some_and(|term| !term.read(cx).is_alive())
    }
}

impl TerminalPane {
    pub fn new(
        cwd: Checked,
        copy_of: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let first = Session::new(Serial(1), cwd, window, cx);
        first.focus.focus(window, cx);
        follow_size(cx, |pane: &Self| {
            pane.tabs()
                .filter_map(Session::screen)
                .cloned()
                .collect::<Vec<_>>()
        });
        Self {
            copy_of,
            groups: vec![Group {
                axis: Axis::Horizontal,
                tabs: vec![first],
            }],
            selected: (0, 0),
            next: 2,
            strip: ScrollHandle::new(),
            asking: None,
        }
    }

    pub(super) fn tabs(&self) -> impl Iterator<Item = &Session> {
        self.groups.iter().flat_map(|group| &group.tabs)
    }

    pub(super) fn active(&self) -> &Session {
        let (group, at) = self.selected;
        &self.groups[group].tabs[at]
    }

    pub(crate) fn move_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for session in self.groups.iter_mut().flat_map(|group| &mut group.tabs) {
            session._focused = Session::on_focus(session.number, &session.focus, window, cx);
        }
    }

    pub fn focus_handle(&self, _: &App) -> FocusHandle {
        self.active().focus.clone()
    }

    fn locate(&self, number: Serial) -> Option<(usize, usize)> {
        self.groups.iter().enumerate().find_map(|(group, row)| {
            let at = row.tabs.iter().position(|tab| tab.number == number)?;
            Some((group, at))
        })
    }

    fn select(&mut self, at: (usize, usize), cx: &mut Context<Self>) {
        self.selected = at;
        self.asking = None;
        let before: usize = self.groups[..at.0]
            .iter()
            .map(|group| group.tabs.len())
            .sum();
        self.strip.scroll_to_item(before + at.1);
        cx.notify();
    }

    pub(super) fn switch(&mut self, number: Serial, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.locate(number) {
            self.select(at, cx);
            self.active().focus.focus(window, cx);
        }
    }

    pub(super) fn cycle(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (group, at) = self.selected;
        let next = if forward {
            if at + 1 < self.groups[group].tabs.len() {
                (group, at + 1)
            } else {
                ((group + 1) % self.groups.len(), 0)
            }
        } else if at > 0 {
            (group, at - 1)
        } else {
            let previous = group.checked_sub(1).unwrap_or(self.groups.len() - 1);
            (previous, self.groups[previous].tabs.len() - 1)
        };
        self.select(next, cx);
        self.active().focus.focus(window, cx);
    }

    /// Only a checked folder can add a PTY. A delayed check must still address
    /// the same tab, even if a sibling exited in the meantime.
    pub fn launch(
        &mut self,
        cwd: Checked,
        request: TerminalRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let number = Serial(self.next);
        let at = match request.action {
            TerminalAction::New => {
                let tab = Session::new(number, cwd, window, cx);
                self.next += 1;
                self.groups.push(Group {
                    axis: Axis::Horizontal,
                    tabs: vec![tab],
                });
                (self.groups.len() - 1, 0)
            }
            TerminalAction::Split(axis) => {
                let Some((group, at)) = self.locate(request.tab) else {
                    return;
                };
                let row = &mut self.groups[group];
                if row.tabs.len() >= MAX_SPLIT {
                    return;
                }
                let tab = Session::new(number, cwd, window, cx);
                self.next += 1;
                row.axis = axis;
                row.tabs.insert(at + 1, tab);
                (group, at + 1)
            }
            TerminalAction::Restart => {
                let Some((group, at)) = self.locate(request.tab) else {
                    return;
                };
                self.groups[group].tabs[at] = Session::new(request.tab, cwd, window, cx);
                (group, at)
            }
            TerminalAction::End => return,
        };
        self.select(at, cx);
    }

    pub(super) fn request(&self, action: TerminalAction, cx: &mut Context<Self>) {
        if matches!(action, TerminalAction::Split(_))
            && self.groups[self.selected.0].tabs.len() >= MAX_SPLIT
        {
            return;
        }
        cx.emit(TerminalRequest {
            action,
            pane: cx.entity_id(),
            tab: self.active().number,
        });
    }

    /// Never move focus out of the composer or another thread when a hidden
    /// session ends. Keep the last screen available for copying and restarting.
    fn exited(
        &mut self,
        number: Serial,
        term: &Entity<Terminal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((group, at)) = self.locate(number) else {
            return;
        };
        let tab = &mut self.groups[group].tabs[at];
        let Ok((screen, shell)) = &mut tab.terminal else {
            return;
        };
        if screen != term || shell.take().is_none() {
            return;
        }
        let focused = tab.focus.is_focused(window);
        if !self.remove((group, at), cx) {
            self.asking = None;
            cx.notify();
        } else if focused {
            self.active().focus.focus(window, cx);
        }
    }

    /// The owner closes the pane when there is no other tab.
    fn remove(&mut self, (group, at): (usize, usize), cx: &mut Context<Self>) -> bool {
        if self.groups.len() == 1 && self.groups[0].tabs.len() == 1 {
            return false;
        }
        let selected = self.active().number;
        self.groups[group].tabs.remove(at);
        let next = if self.groups[group].tabs.is_empty() {
            self.groups.remove(group);
            (group.min(self.groups.len() - 1), 0)
        } else {
            (group, at.min(self.groups[group].tabs.len() - 1))
        };
        if let Some(kept) = self.locate(selected) {
            self.selected = kept;
            cx.notify();
        } else {
            self.select(next, cx);
        }
        true
    }

    pub(super) fn end(
        &mut self,
        action: TerminalAction,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !confirmed
            && let Ok((term, Some(shell))) = &self.active().terminal
            && term.read(cx).is_alive()
            && shell.busy()
        {
            self.asking = Some(action);
            cx.notify();
        } else if action == TerminalAction::End && self.remove(self.selected, cx) {
            self.active().focus.focus(window, cx);
        } else {
            self.request(action, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Program;
    use std::{ffi::OsStr, os::unix::fs::symlink, path::Path};

    #[test]
    fn terminal_override_is_one_executable_and_never_a_command_line() {
        let project = tempfile::tempdir().unwrap();
        let shell = project.path().join("Login Shell");
        symlink("/bin/sh", &shell).unwrap();
        let program = |name: &OsStr| Program::interactive(project.path(), Some(name));
        let named = program(OsStr::new(" sh ")).unwrap();
        assert!(Path::new(&named.path).is_absolute());
        assert_eq!(Path::new(&named.path).file_name().unwrap(), "sh");
        let exact = program(shell.as_os_str()).unwrap();
        assert_eq!(Path::new(&exact.path), shell);
        assert_eq!(exact.args, ["-l"]);
        assert_eq!(exact.folder, project.path());
        let plain = tempfile::NamedTempFile::new_in(project.path()).unwrap();
        for bad in [
            OsStr::new("./Login Shell"),
            OsStr::new("sh -c exit"),
            OsStr::new("\"/bin/sh\""),
            OsStr::new("/bin/sh -l"),
            OsStr::new("missing-shell-here"),
            plain.path().as_os_str(),
            project.path().as_os_str(),
        ] {
            assert!(program(bad).is_err(), "{bad:?}");
        }
    }
}
