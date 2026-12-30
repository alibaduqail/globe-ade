use crate::chat::PanelAction;

pub(super) fn shortcuts() -> Vec<super::Shortcut<'static>> {
    use PanelAction::*;
    [
        (
            "rightPanel.toggle",
            "Show or hide the right panel",
            "secondary-alt-l",
            Toggle,
        ),
        ("rightPanel.new", "New right panel tab", "secondary-t", New),
        (
            "rightPanel.toggleMaximized",
            "Maximize or restore the right panel",
            "secondary-alt-shift-e",
            ToggleMaximized,
        ),
        (
            "rightPanel.close",
            "Close selected panel tabs",
            "secondary-w",
            Close,
        ),
        (
            "threadPanel.toggle",
            "Show or hide thread details",
            "secondary-shift-l",
            ToggleThread,
        ),
        (
            "view.reopenClosed",
            "Reopen closed panel tab",
            "secondary-shift-t",
            ReopenClosed,
        ),
        (
            "diff.toggle",
            "Show or hide changes",
            "secondary-alt-g",
            ToggleDiff,
        ),
        (
            "filePicker.toggle",
            "Show or hide the file picker",
            "secondary-p",
            ToggleFiles,
        ),
    ]
    .into_iter()
    .map(|(command, what, key, action)| super::Shortcut {
        command,
        section: "Tools",
        what,
        keys: vec![key],
        action: Box::new(action),
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use crate::shell::tests::{click, setup};
    use gpui::{TestAppContext, px, size};

    #[gpui::test]
    fn panel_shortcuts_follow_the_selected_thread_and_close_its_tab_before_the_window(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let profile = tempfile::tempdir().unwrap();
        let project = profile.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(
            profile.path().join("keybindings.json"),
            r#"[{"command":"rightPanel.new","key":"mod+alt+y","when":"rightPanelOpen && !terminalFocus"}]"#,
        )
        .unwrap();
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1330.), px(820.)));
        w.update(|window, cx| {
            cx.set_reduce_motion(true);
            shell.update(cx, |shell, cx| {
                shell.open_folders(vec![project], window, cx);
                shell.inbox.scope = crate::shell::inbox::Scope::Project;
                shell.preferences = Some(profile.path().join("spaces.json"));
                shell.load_shortcuts(cx);
            });
        });
        w.run_until_parked();
        w.simulate_input("First prompt");
        w.simulate_keystrokes("secondary-alt-y");
        assert!(w.debug_bounds("panel-launcher").is_none());
        w.simulate_keystrokes("secondary-alt-l l");
        w.simulate_input("Unfinished URL");
        w.simulate_keystrokes("secondary-alt-y");
        assert!(w.debug_bounds("panel-launcher").is_some());
        w.simulate_keystrokes("escape");
        assert!(w.debug_bounds("linked-items").is_some());
        click(w, "new-thread");
        w.run_until_parked();
        assert!(w.debug_bounds("tool-bar").is_none());
        w.simulate_input("Second prompt");
        w.simulate_keystrokes("secondary-shift-t");
        assert!(w.debug_bounds("tool-bar").is_none());
        click(w, "thread-1");
        w.run_until_parked();
        assert!(w.debug_bounds("linked-items").is_some());
        w.simulate_keystrokes("secondary-w");
        assert!(w.debug_bounds("composer").is_some());
        assert!(w.debug_bounds("tool-bar").is_none());
        w.simulate_keystrokes("secondary-k");
        w.simulate_input("Reopen closed panel tab");
        w.run_until_parked();
        assert!(w.debug_bounds("palette-empty").is_none());
        w.simulate_keystrokes("enter");
        w.run_until_parked();
        assert!(w.debug_bounds("linked-items").is_some());
        w.simulate_keystrokes("secondary-a secondary-c");
        assert_eq!(
            w.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("Unfinished URL")
        );
        w.simulate_keystrokes("secondary-shift-l");
        assert!(w.debug_bounds("thread-details").is_some());
        w.simulate_keystrokes("secondary-shift-l");
        assert!(w.debug_bounds("thread-details").is_none());

        w.simulate_keystrokes("secondary-j");
        crate::chat::tests::wait_for(w, "terminal in right panel", |w| {
            w.debug_bounds("terminal-pane").is_some()
        });
        w.simulate_keystrokes(if cfg!(target_os = "macos") {
            "secondary-w"
        } else {
            "ctrl-alt-w"
        });
        if w.debug_bounds("terminal-end-anyway").is_some() {
            click(w, "terminal-end-anyway");
        }
        assert!(w.debug_bounds("terminal-pane").is_none());
        assert!(w.debug_bounds("linked-items").is_some());
    }
}
