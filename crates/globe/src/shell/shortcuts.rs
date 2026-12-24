//! Globe's keyboard shortcuts. `secondary-` is Command on macOS and Control
//! elsewhere, so each shortcut is written once and its label is read back from it.
use super::{
    EditSpace, ImportProjects, NewThread, NextSpace, NextThread, OpenCommands, OpenSettings,
    PaneLeft, PaneRight, PreviousSpace, PreviousThread, Quit, SettleThread, ToggleSidebar,
    ToggleTerminal,
};
use gpui::{Action, App, KeyBinding, Keystroke, Modifiers};
use gpui_component::kbd::Kbd;

pub(super) fn bind(cx: &mut App) {
    let shortcuts: [(&str, Box<dyn Action>); 15] = [
        ("secondary-k", Box::new(OpenCommands)),
        ("secondary-,", Box::new(OpenSettings)),
        ("ctrl-`", Box::new(ToggleTerminal)),
        ("secondary-shift-i", Box::new(ImportProjects)),
        ("secondary-s", Box::new(ToggleSidebar)),
        ("secondary-n", Box::new(NewThread)),
        // A keyboard reports Shift and a bracket as the brace, without Shift.
        ("secondary-}", Box::new(NextThread)),
        ("secondary-{", Box::new(PreviousThread)),
        ("secondary-alt-right", Box::new(PaneRight)),
        ("secondary-alt-left", Box::new(PaneLeft)),
        ("secondary-shift-s", Box::new(SettleThread)),
        ("ctrl-tab", Box::new(NextSpace)),
        ("ctrl-shift-tab", Box::new(PreviousSpace)),
        ("secondary-shift-,", Box::new(EditSpace)),
        ("secondary-q", Box::new(Quit)),
    ];
    let bindings = shortcuts.map(|(keys, action)| {
        KeyBinding::load(keys, action, None, false, None, cx).expect("a valid shortcut")
    });
    cx.bind_keys(bindings);
}

/// The shortcut for `action` as this system writes it, such as `⇧⌘S` or `Ctrl+Shift+S`.
pub(super) fn label(action: &dyn Action, cx: &App) -> String {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).next_back();
    let Some(key) = binding.and_then(|binding| binding.keystrokes().first()) else {
        return String::new();
    };
    Kbd::format(&Keystroke {
        modifiers: *key.modifiers(),
        key: key.key().into(),
        key_char: None,
    })
}

/// The shortcut for the space at `index`, which the shell reads from the number keys.
pub(super) fn space_label(index: usize, cx: &App) -> String {
    Kbd::format(&Keystroke {
        modifiers: Modifiers::secondary_key(cx),
        key: (index + 1).to_string(),
        key_char: None,
    })
}
