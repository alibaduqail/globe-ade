//! Globe's keyboard shortcuts. `secondary-` is Command on macOS and Control
//! elsewhere, so each shortcut is written once and its label is read back from it.
//! The page that lists them reads the same table.
//!
//! Not every keyboard has every key. A shortcut needs one that all of them have,
//! such as a letter or an arrow, and shows that one. Never write `shift-` with a
//! punctuation key: a keyboard reports the character that Shift makes of it.
use super::{
    AllowRequest, CloseWindow, DenyRequest, EditSpace, ImportProjects, LastThread, NewThread,
    NextSpace, NextThread, NextWaiting, OpenCommands, OpenMainChat, OpenSettings, PaneLeft,
    PaneRight, PreviousSpace, PreviousThread, Quit, SettleThread, ShowShortcuts, StopReply,
    TakeBack, ToggleSidebar, ToggleTerminal, ToggleThreads,
    reading::{
        EarlierPrompt, Find, FindEverywhere, FindNext, FindPrevious, LaterPrompt, PageBack, PageOn,
        ToEnd, ToStart,
    },
};
use crate::text_size::{LargerText, SmallerText, UsualTextSize};
use gpui::{
    Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, Modifiers, OperatingSystem,
};
use gpui_component::kbd::Kbd;
use std::rc::Rc;

struct Shortcut {
    section: &'static str,
    what: &'static str,
    /// The first is the one Globe shows.
    keys: Vec<&'static str>,
    action: Box<dyn Action>,
}

const SECTIONS: [&str; 5] = ["Threads", "Spaces", "Reading", "Tools", "Globe"];

fn table(linux: bool) -> Vec<Shortcut> {
    let entry = |section, what, keys: &[&'static str], action: Box<dyn Action>| Shortcut {
        section,
        what,
        keys: keys.to_vec(),
        action,
    };
    // Many Linux desktops switch workspaces with Control, Alt and an arrow.
    let (next, previous) = match linux {
        true => ("ctrl-pagedown", "ctrl-pageup"),
        false => ("secondary-alt-down", "secondary-alt-up"),
    };
    let [threads, spaces, reading, tools, globe] = SECTIONS;
    vec![
        entry(threads, "New thread", &["secondary-n"], Box::new(NewThread)),
        // A keyboard reports Shift and a bracket as the brace, without Shift.
        entry(
            threads,
            "Next thread",
            &[next, "secondary-}"],
            Box::new(NextThread),
        ),
        entry(
            threads,
            "Previous thread",
            &[previous, "secondary-{"],
            Box::new(PreviousThread),
        ),
        entry(
            threads,
            "Next thread that needs you",
            &["secondary-shift-a"],
            Box::new(NextWaiting),
        ),
        entry(
            threads,
            "Back to the last thread",
            &["secondary-b"],
            Box::new(LastThread),
        ),
        entry(
            threads,
            "Settle or reopen the thread",
            &["secondary-shift-s"],
            Box::new(SettleThread),
        ),
        entry(
            threads,
            "Undo settling",
            &["secondary-z"],
            Box::new(TakeBack),
        ),
        entry(
            threads,
            "Allow what the agent asks for",
            &["secondary-enter"],
            Box::new(AllowRequest),
        ),
        entry(
            threads,
            "Deny what the agent asks for",
            &["secondary-d"],
            Box::new(DenyRequest),
        ),
        entry(
            threads,
            "Stop the reply",
            &["secondary-."],
            Box::new(StopReply),
        ),
        entry(
            threads,
            "Go to the pane on the right",
            &["secondary-alt-right"],
            Box::new(PaneRight),
        ),
        entry(
            threads,
            "Go to the pane on the left",
            &["secondary-alt-left"],
            Box::new(PaneLeft),
        ),
        entry(
            spaces,
            "Main Chat",
            &["secondary-shift-m"],
            Box::new(OpenMainChat),
        ),
        entry(
            spaces,
            "Show or hide the space’s threads",
            &["secondary-shift-t"],
            Box::new(ToggleThreads),
        ),
        entry(spaces, "Next space", &["ctrl-tab"], Box::new(NextSpace)),
        entry(
            spaces,
            "Previous space",
            &["ctrl-shift-tab"],
            Box::new(PreviousSpace),
        ),
        entry(
            spaces,
            "Edit space",
            &["secondary-shift-e"],
            Box::new(EditSpace),
        ),
        entry(
            spaces,
            "Import projects",
            &["secondary-shift-i"],
            Box::new(ImportProjects),
        ),
        entry(
            reading,
            "Find in the thread",
            &["secondary-f"],
            Box::new(Find),
        ),
        entry(
            reading,
            "Find in all threads",
            &["secondary-shift-f"],
            Box::new(FindEverywhere),
        ),
        entry(reading, "Next match", &["secondary-g"], Box::new(FindNext)),
        entry(
            reading,
            "Previous match",
            &["secondary-shift-g"],
            Box::new(FindPrevious),
        ),
        entry(
            reading,
            "Previous prompt",
            &["alt-up"],
            Box::new(EarlierPrompt),
        ),
        entry(reading, "Next prompt", &["alt-down"], Box::new(LaterPrompt)),
        entry(
            reading,
            "Page up, also in a long request and in Settings",
            &["pageup"],
            Box::new(PageBack),
        ),
        entry(
            reading,
            "Page down, also in a long request and in Settings",
            &["pagedown"],
            Box::new(PageOn),
        ),
        entry(
            reading,
            "Start of the thread",
            &["secondary-home"],
            Box::new(ToStart),
        ),
        entry(
            reading,
            "End of the thread",
            &["secondary-end"],
            Box::new(ToEnd),
        ),
        // The first two are one key on many keyboards, with and without Shift.
        entry(
            reading,
            "Larger text",
            &["secondary-+", "secondary-="],
            Box::new(LargerText),
        ),
        entry(
            reading,
            "Smaller text",
            &["secondary--"],
            Box::new(SmallerText),
        ),
        entry(
            reading,
            "Usual text size",
            &["secondary-0"],
            Box::new(UsualTextSize),
        ),
        entry(
            tools,
            "Show or hide the terminal",
            &["secondary-j", "ctrl-`"],
            Box::new(ToggleTerminal),
        ),
        entry(
            tools,
            "Show or hide the sidebar",
            &["secondary-s"],
            Box::new(ToggleSidebar),
        ),
        entry(
            globe,
            "Search and commands",
            &["secondary-k"],
            Box::new(OpenCommands),
        ),
        entry(globe, "Settings", &["secondary-,"], Box::new(OpenSettings)),
        entry(
            globe,
            "Keyboard shortcuts",
            &["secondary-/"],
            Box::new(ShowShortcuts),
        ),
        entry(
            globe,
            "Close the window",
            &["secondary-w"],
            Box::new(CloseWindow),
        ),
        entry(globe, "Quit Globe", &["secondary-q"], Box::new(Quit)),
    ]
}

/// On Linux these belong to the program in the terminal. Beside some is what
/// does the same there, with Shift as in other terminals.
const TERMINAL: [(&str, Option<&str>); 14] = [
    ("secondary-k", Some("ctrl-shift-k")),
    ("secondary-n", Some("ctrl-shift-n")),
    ("secondary-j", Some("ctrl-shift-j")),
    ("secondary-q", Some("ctrl-shift-q")),
    ("secondary-f", Some("ctrl-shift-f")),
    ("secondary-g", None),
    ("secondary-b", None),
    ("secondary-w", None),
    ("secondary-home", None),
    ("secondary-end", None),
    ("secondary-s", None),
    // The end of what is typed, which closes a shell.
    ("secondary-d", None),
    ("secondary-z", None),
    ("secondary-/", None),
];

pub(super) fn bind(cx: &mut App) {
    let linux = cx.platform_info().os == OperatingSystem::Linux;
    let context = |text| KeyBindingContextPredicate::parse(text).expect("a valid context");
    let (inside, outside) = (Rc::new(context("Terminal")), Rc::new(context("!Terminal")));
    // A field has its own use for some of the keys that move through the thread.
    // The composer is too short to need them.
    let composer = Rc::new(context("Conversation > Input"));
    let mut bindings = Vec::new();
    for shortcut in table(linux) {
        // `label` reads the last one.
        for keys in shortcut.keys.into_iter().rev() {
            let taken = TERMINAL.iter().find(|(taken, _)| linux && *taken == keys);
            // In the terminal, the key stands in for another one.
            let held = keys.replace("secondary-", "ctrl-");
            let mut instead = TERMINAL.iter().filter_map(|(_, instead)| *instead);
            let lent = linux && instead.any(|instead| instead == held);
            // Without Command or Control, a key is for the program on any system.
            let bare = !keys.contains("secondary-") && !keys.contains("ctrl-");
            let mut bind = |keys: &str, context| {
                // macOS moves these to a key that the keyboard has.
                let moves = keys.ends_with(['{', '}', '`', '/']);
                let action = shortcut.action.boxed_clone();
                let binding = KeyBinding::load(keys, action, context, moves, None, cx);
                bindings.push(binding.expect("a valid shortcut"));
            };
            if let Some((_, Some(instead))) = taken {
                bind(instead, Some(inside.clone()));
            }
            if shortcut.section == "Reading" {
                bind(keys, Some(composer.clone()));
            }
            let elsewhere = bare || lent || taken.is_some();
            bind(keys, elsewhere.then(|| outside.clone()));
        }
    }
    cx.bind_keys(bindings);
}

fn format(binding: &KeyBinding) -> Option<String> {
    let key = binding.keystrokes().first()?;
    Some(Kbd::format(&Keystroke {
        modifiers: *key.modifiers(),
        key: key.key().into(),
        key_char: None,
    }))
}

/// The shortcut for `action` as this system writes it, such as `⇧⌘S` or `Ctrl+Shift+S`.
pub(super) fn label(action: &dyn Action, cx: &App) -> String {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).next_back();
    binding.and_then(format).unwrap_or_default()
}

/// What a shortcut does, and every key for it.
type Row = (&'static str, Vec<String>);

/// Every shortcut, by section.
pub(super) fn list(cx: &App) -> Vec<(&'static str, Vec<Row>)> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut sections: Vec<_> = SECTIONS.map(|name| (name, Vec::new())).into();
    for shortcut in table(cx.platform_info().os == OperatingSystem::Linux) {
        let bindings = keymap.bindings_for_action(shortcut.action.as_ref()).rev();
        let mut keys: Vec<String> = Vec::new();
        for key in bindings.filter_map(format) {
            // One key can be bound for more than one place.
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let place = SECTIONS.iter().position(|name| *name == shortcut.section);
        sections[place.unwrap_or_default()]
            .1
            .push((shortcut.what, keys));
    }
    // The composer reads these itself, while it is empty.
    let composer = [
        ("Bring back an earlier message", "up"),
        ("Choose the marked answer", "enter"),
    ];
    sections[0].1.extend(composer.map(|(what, key)| {
        let key = Keystroke {
            key: key.into(),
            ..Keystroke::default()
        };
        (what, vec![Kbd::format(&key)])
    }));
    let spaces = [0, 8].map(|index| space_label(index, cx)).join(" to ");
    sections[1]
        .1
        .push(("Go to one of the first nine", vec![spaces]));
    sections
}

/// Whether `key` is the shortcut for `action`.
pub(super) fn is(key: &Keystroke, action: &dyn Action, cx: &App) -> bool {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let typed = std::slice::from_ref(key);
    keymap
        .bindings_for_action(action)
        .any(|binding| binding.match_keystrokes(typed) == Some(false))
}

/// The shortcut for the space at `index`, which the shell reads from the number keys.
pub(super) fn space_label(index: usize, cx: &App) -> String {
    Kbd::format(&Keystroke {
        modifiers: Modifiers::secondary_key(cx),
        key: (index + 1).to_string(),
        key_char: None,
    })
}
