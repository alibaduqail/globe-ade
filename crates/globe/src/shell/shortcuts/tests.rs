use super::{keymap, label, table};
use crate::shell::{NewThread, tests::setup};
use gpui::{Keystroke, OperatingSystem, TestAppContext};

fn assigned(key: &str) -> keymap::Assignment {
    keymap::Assignment {
        key: key.to_owned(),
        order: 0,
        condition: None,
    }
}

#[gpui::test]
fn a_freed_project_number_can_trigger_another_command(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let second = folder.path().join("second");
    std::fs::create_dir(&second).unwrap();
    std::fs::write(
        folder.path().join("keybindings.json"),
        r#"[
        {"command":"project.jump.1","key":"mod+alt+y"},
        {"command":"sidebar.toggle","key":"mod+alt+1"}
    ]"#,
    )
    .unwrap();
    let (shell, w) = setup(cx);
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.open_folders(vec![second], window, cx);
            s.preferences = Some(folder.path().join("spaces.json"));
            s.load_shortcuts(cx);
        });
    });
    w.run_until_parked();
    let state =
        |w: &gpui::VisualTestContext| shell.read_with(w, |s, _| (s.active, s.sidebar_collapsed));
    assert_eq!(state(w), (1, false));
    w.simulate_keystrokes("secondary-alt-1");
    assert_eq!(state(w), (1, true));
    w.simulate_keystrokes("secondary-alt-y");
    assert_eq!(state(w), (0, true));
}

#[gpui::test]
fn remapping_replaces_the_whole_command_and_retains_external_bindings(cx: &mut TestAppContext) {
    let (_, w) = setup(cx);
    w.update(|_, cx| {
        use gpui::{KeyBinding, KeyBindingMetaIndex};
        let marker = KeyBindingMetaIndex(101);
        cx.bind_keys([KeyBinding::new("ctrl-f13", gpui_base::input::Copy, None).with_meta(marker)]);
        let mut imported =
            keymap::Overrides::from([("chat.new".into(), vec![assigned("ctrl-f13")])]);
        assert_eq!(keymap::protect_controls(&mut imported, cx), 1);
        assert!(imported.is_empty());
        let baseline = cx.key_bindings().borrow().bindings().len();
        let original = label(&NewThread, cx);
        let replacement =
            keymap::Overrides::from([("chat.new".into(), vec![assigned("secondary-alt-y")])]);
        keymap::install(&replacement, cx);
        let key = Keystroke::parse_with_os("secondary-alt-y", cx.platform_info().os).unwrap();
        assert!(super::is(&key, &NewThread, cx));
        assert_ne!(label(&NewThread, cx), original);
        keymap::install(
            &keymap::Overrides::from([("chat.new".into(), Vec::new())]),
            cx,
        );
        assert!(label(&NewThread, cx).is_empty());
        assert!(!super::is(&key, &NewThread, cx));
        keymap::install(&keymap::Overrides::default(), cx);
        assert_eq!(label(&NewThread, cx), original);
        let map = cx.key_bindings();
        let map = map.borrow();
        assert_eq!(map.bindings().len(), baseline);
        assert_eq!(map.bindings().next_back().unwrap().meta(), Some(marker));
    });
}

#[gpui::test]
fn linux_profile_scopes_its_keys_to_the_terminal_and_preserves_shell_input(
    cx: &mut TestAppContext,
) {
    use crate::terminal::NewTerminal;
    use gpui::{KeyContext, PlatformInfo, PlatformTarget};
    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Linux,
        target: PlatformTarget::Native,
    });
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("keybindings.json"),
        r#"[
        {"key":"mod+alt+y","command":"terminal.new","when":"terminalFocus"},
        {"key":"mod+alt+y","command":"chat.new","when":"isDesktop && !terminalFocus"},
        {"key":"mod+alt+g","command":"chat.new","when":"unknownContext"}
    ]"#,
    )
    .unwrap();
    let (shell, w) = setup(cx);
    shell.update(w, |s, cx| {
        s.preferences = Some(folder.path().join("spaces.json"));
        s.load_shortcuts(cx);
    });
    w.run_until_parked();
    w.update(|_, cx| {
        let map = cx.key_bindings();
        let map = map.borrow();
        let key = Keystroke::parse_with_os("ctrl-alt-y", OperatingSystem::Linux).unwrap();
        let terminal = [
            KeyContext::parse("TerminalTabs").unwrap(),
            KeyContext::parse("Terminal").unwrap(),
        ];
        let chat = [
            KeyContext::parse("Conversation").unwrap(),
            KeyContext::parse("Input").unwrap(),
        ];
        let bound =
            |stack: &[KeyContext]| map.bindings_for_input(std::slice::from_ref(&key), stack).0;
        let inside = bound(&terminal);
        let outside = bound(&chat);
        assert!(
            inside
                .iter()
                .any(|b| b.action().as_any().is::<NewTerminal>())
        );
        assert!(
            inside
                .iter()
                .all(|b| !b.action().as_any().is::<NewThread>())
        );
        assert!(
            outside
                .iter()
                .any(|b| b.action().as_any().is::<NewThread>())
        );
        assert!(
            outside
                .iter()
                .all(|b| !b.action().as_any().is::<NewTerminal>())
        );
        let original = Keystroke::parse_with_os("ctrl-n", OperatingSystem::Linux).unwrap();
        assert!(!super::is(&original, &NewThread, cx));
    });
}

#[gpui::test]
fn a_profile_override_changes_dispatch_and_an_unassigned_command_stays_in_the_menu(
    cx: &mut TestAppContext,
) {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("keybindings.json"),
        r#"[
        {"key":"mod+alt+y","command":"sidebar.toggle"},
        {"key":"mod+/","command":"settings.keyboard","when":"false"}
    ]"#,
    )
    .unwrap();
    let (shell, w) = setup(cx);
    shell.update(w, |s, cx| {
        s.preferences = Some(folder.path().join("spaces.json"));
        s.load_shortcuts(cx);
    });
    w.run_until_parked();
    let collapsed = |w: &gpui::VisualTestContext| shell.read_with(w, |s, _| s.sidebar_collapsed);
    let before = collapsed(w);
    w.simulate_keystrokes("secondary-alt-s");
    assert_eq!(collapsed(w), before);
    w.simulate_keystrokes("secondary-alt-y");
    assert_ne!(collapsed(w), before);
    w.simulate_keystrokes("secondary-/");
    assert!(w.debug_bounds("shortcuts-list").is_none());
    w.dispatch_action(crate::shell::ShowShortcuts);
    w.run_until_parked();
    assert!(w.debug_bounds("shortcuts-list").is_some());
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn dictation_release_follows_the_new_key_and_modifiers(cx: &mut TestAppContext) {
    use crate::shell::voice::ToggleVoice;
    use gpui::Modifiers;
    let (_, w) = setup(cx);
    w.update(|_, cx| {
        let remap =
            keymap::Overrides::from([("composer.dictation".into(), vec![assigned("ctrl-alt-y")])]);
        keymap::install(&remap, cx);
        assert!(super::key_matches(&ToggleVoice, "Y", cx));
        assert!(!super::key_matches(&ToggleVoice, "d", cx));
        let keys = Modifiers {
            control: true,
            alt: true,
            ..Modifiers::default()
        };
        assert!(super::modifiers_match(&ToggleVoice, &keys, cx));
        assert!(!super::modifiers_match(
            &ToggleVoice,
            &Modifiers::control(),
            cx
        ));
        keymap::install(
            &keymap::Overrides::from([("composer.dictation".into(), Vec::new())]),
            cx,
        );
        assert!(!super::key_matches(&ToggleVoice, "y", cx));
        assert!(!super::modifiers_match(&ToggleVoice, &keys, cx));
    });
}

#[gpui::test]
fn conflicts_respect_contexts_and_display_the_occupied_command(cx: &mut TestAppContext) {
    let (_, w) = setup(cx);
    w.update(|_, cx| {
        let entries = table(cx.platform_info().os == OperatingSystem::Linux);
        let command = |id: &str| entries.iter().find(|s| s.command == id).unwrap();
        let used = keymap::conflict(command("chat.new"), Some("secondary-k"), None, cx);
        assert!(used.unwrap().contains("Search and commands"));
        assert!(
            keymap::conflict(command("composer.stash"), Some("secondary-s"), None, cx).is_none()
        );
        assert!(keymap::conflict(command("editor.save"), Some("secondary-s"), None, cx).is_none());
        assert!(keymap::conflict(command("chat.new"), Some("secondary-alt-y"), None, cx).is_none());
    });
}

#[gpui::test]
fn edit_conflict_unassign_reset_and_reload_run_through_settings(cx: &mut TestAppContext) {
    use crate::shell::tests::click;
    let folder = tempfile::tempdir().unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(gpui::size(gpui::px(1240.), gpui::px(840.)));
    shell.update(w, |s, cx| {
        s.preferences = Some(folder.path().join("spaces.json"));
        s.load_shortcuts(cx);
    });
    w.run_until_parked();
    let initial = w.update(|_, cx| label(&NewThread, cx));
    w.simulate_keystrokes("secondary-/");
    click(w, "shortcut-chat.new");
    w.run_until_parked();
    assert!(w.debug_bounds("shortcut-save").is_some());
    w.simulate_input("mod+k");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("shortcut-conflict").is_some());
    assert!(!folder.path().join("keybindings.json").exists());
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("mod+alt+y");
    click(w, "shortcut-save");
    w.run_until_parked();
    assert_ne!(w.update(|_, cx| label(&NewThread, cx)), initial);
    assert!(folder.path().join("keybindings.json").exists());
    w.update(|_, cx| super::bind(cx));
    assert_eq!(w.update(|_, cx| label(&NewThread, cx)), initial);
    shell.update(w, |s, cx| s.load_shortcuts(cx));
    w.run_until_parked();
    assert_ne!(w.update(|_, cx| label(&NewThread, cx)), initial);
    click(w, "shortcut-chat.new");
    w.run_until_parked();
    click(w, "shortcut-unassign");
    w.run_until_parked();
    assert!(w.update(|_, cx| label(&NewThread, cx)).is_empty());
    click(w, "shortcut-chat.new");
    w.run_until_parked();
    click(w, "shortcut-reset");
    w.run_until_parked();
    assert_eq!(w.update(|_, cx| label(&NewThread, cx)), initial);
}

#[gpui::test]
fn contextual_project_script_keeps_its_key_outside_other_contexts(cx: &mut TestAppContext) {
    use crate::shell::tests::click;
    use gpui::KeyContext;
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("keybindings.json"), r#"[
        {"command":"script.run-tests.run","key":"mod+alt+y","when":"composerFocus && !terminalFocus"},
        {"command":"script.run-tests.run","key":"mod+alt+u","when":"terminalFocus"}
    ]"#).unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(850.)));
    shell.update(w, |s, cx| {
        s.preferences = Some(folder.path().join("spaces.json"));
        s.load_shortcuts(cx);
    });
    w.run_until_parked();
    w.update(|_, cx| {
        let entries = table(cx.platform_info().os == OperatingSystem::Linux);
        let key = Keystroke::parse_with_os("secondary-alt-y", cx.platform_info().os).unwrap();
        let map = cx.key_bindings();
        let map = map.borrow();
        let count = |stack: &[KeyContext]| {
            map.bindings_for_input(std::slice::from_ref(&key), stack)
                .0
                .len()
        };
        let chat = [
            KeyContext::parse("Conversation").unwrap(),
            KeyContext::parse("Input").unwrap(),
        ];
        assert_eq!(count(&chat), 1);
        assert_eq!(count(&[KeyContext::parse("Terminal").unwrap()]), 0);
        let terminal = Keystroke::parse_with_os("secondary-alt-u", cx.platform_info().os).unwrap();
        let scripts = |context: &[KeyContext]| {
            map.bindings_for_input(std::slice::from_ref(&terminal), context)
                .0
                .iter()
                .any(|b| b.action().as_any().is::<super::RunScript>())
        };
        assert!(scripts(&[KeyContext::parse("Terminal").unwrap()]));
        assert!(!scripts(&chat));
        let chat_new = entries.iter().find(|s| s.command == "chat.new").unwrap();
        assert!(
            keymap::conflict(chat_new, Some("secondary-alt-y"), None, cx)
                .unwrap()
                .contains("run-tests")
        );
    });
    w.dispatch_action(crate::shell::ShowShortcuts);
    w.run_until_parked();
    click(w, "shortcut-script.run-tests.run");
    w.run_until_parked();
    click(w, "shortcut-scope-0");
    w.run_until_parked();
    w.simulate_input("mod+alt+i");
    click(w, "shortcut-save");
    w.run_until_parked();
    assert!(
        w.debug_bounds("shortcut-conflict").is_some(),
        "Issues owns this key"
    );
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("mod+alt+f8");
    click(w, "shortcut-save");
    w.run_until_parked();
    assert!(w.debug_bounds("shortcut-conflict").is_none());
    let path = folder.path().join("keybindings.json");
    let saved = || super::profile::Profile::read(&path).unwrap().resolve(false);
    let keys = || {
        saved().bindings["script.run-tests.run"]
            .iter()
            .map(|a| a.key.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(), ["secondary-alt-u", "secondary-alt-f8"]);
    click(w, "shortcut-script.run-tests.run");
    w.run_until_parked();
    click(w, "shortcut-unassign");
    w.run_until_parked();
    assert_eq!(keys(), ["secondary-alt-u"]);
}
