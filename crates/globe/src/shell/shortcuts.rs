//! Globe's keyboard shortcuts. `secondary-` is Command on macOS and Control
//! elsewhere, so each shortcut is written once and its label is read back from it.
//! The page that lists them reads the same table.
//!
//! Not every keyboard has every key. A shortcut needs one that all of them have,
//! such as a letter or an arrow, and shows that one. Never write `shift-` with a
//! punctuation key: a keyboard reports the character that Shift makes of it.
mod chord;
pub(super) mod composer;
mod keymap;
mod panels;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) mod preview;
mod profile;
mod script_id;
mod scripts;
pub(crate) use scripts::ScriptGuard;
#[cfg(test)]
mod tests;
mod view;

pub(super) use view::Shortcuts;

use super::{
    AllowRequest, CloseWindow, DenyRequest, EditSpace, ImportProjects, LastThread, NewScratch,
    NewThread, NextSpace, NextThread, NextWaiting, OpenCommands, OpenSettings, PaneLeft, PaneRight,
    PreviousSpace, PreviousThread, Quit, SettleThread, ShowShortcuts, StopReply, TakeBack,
    ToggleSidebar, ToggleTerminal,
    controls::{ChooseModel, ChoosePermissions, TogglePlan, ToggleWorkspace},
    reading::{
        EarlierPrompt, Find, FindEverywhere, FindNext, FindPrevious, LaterPrompt, PageBack, PageOn,
        ToEnd, ToStart,
    },
};
use crate::{
    document::SaveFile,
    terminal::{
        CloseTerminal, NewTerminal, NextTerminal, PreviousTerminal, SelectTerminalOutput,
        SplitTerminal, StackTerminal, TerminalEnd, TerminalPageDown, TerminalPageUp, TerminalStart,
    },
    text_size::{LargerText, SmallerText, UsualTextSize},
};
#[cfg(target_os = "macos")]
use gpui::Modifiers;
use gpui::{Action, App, KeyBinding, Keystroke, OperatingSystem};
use gpui_component::kbd::Kbd;

#[derive(Clone, PartialEq, Action)]
#[action(no_json)]
pub(super) struct ProjectSlot(pub(super) usize);

#[derive(Clone, PartialEq, Action)]
#[action(no_json)]
pub(super) struct RunScript(pub(super) String);

struct Shortcut<'a> {
    command: &'a str,
    section: &'static str,
    what: &'a str,
    /// The first is the one Globe shows.
    keys: Vec<&'static str>,
    action: Box<dyn Action>,
}

const SECTIONS: [&str; 6] = [
    "Threads", "Projects", "Reading", "Tools", "Globe", "Terminal",
];

fn script_entry(command: &str) -> Option<Shortcut<'_>> {
    let id = script_id::parse(command)?;
    Some(Shortcut {
        command,
        what: id,
        section: "Project actions",
        keys: Vec::new(),
        action: Box::new(RunScript(id.to_owned())),
    })
}

fn lookup(command: &str, linux: bool) -> Option<Shortcut<'_>> {
    script_entry(command).or_else(|| table(linux).into_iter().find(|e| e.command == command))
}

fn table(linux: bool) -> Vec<Shortcut<'static>> {
    let entry = |command, section, what, keys: &[&'static str], action: Box<dyn Action>| Shortcut {
        command,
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
    let [threads, spaces, reading, tools, globe, terminal] = SECTIONS;
    let in_shell = |mac: &'static str, linux_key: &'static str| if linux { linux_key } else { mac };
    let mut commands = vec![
        entry(
            "chat.new",
            threads,
            "New thread",
            &["secondary-n"],
            Box::new(NewThread),
        ),
        entry(
            "thread.popout",
            threads,
            "Pop out or return thread",
            &[],
            Box::new(super::PopOutThread),
        ),
        entry(
            "theme.choose",
            globe,
            "Themes and fonts",
            &["secondary-alt-t"],
            Box::new(super::ChangeTheme),
        ),
        entry(
            "theme.cycle",
            globe,
            "Cycle appearance",
            &["secondary-alt-shift-t"],
            Box::new(super::ChangeAppearance),
        ),
        entry(
            "chat.newWithoutProject",
            threads,
            "New thread without a project",
            &["secondary-alt-n"],
            Box::new(NewScratch),
        ),
        #[cfg(target_os = "macos")]
        entry(
            "composer.dictation",
            threads,
            "Start or stop dictation",
            &["secondary-shift-d"],
            Box::new(super::voice::ToggleVoice),
        ),
        entry(
            "composer.delegate",
            threads,
            "Delegate draft to a new agent",
            &["secondary-shift-u"],
            Box::new(super::DelegateDraft),
        ),
        entry(
            "composer.stash",
            threads,
            "Stash or restore prompt",
            &["secondary-s"],
            Box::new(super::stash::StashPrompt),
        ),
        entry(
            "composer.sendBackground",
            threads,
            "Start in background or send and go to next thread",
            &["secondary-alt-enter"],
            Box::new(super::SendBackground),
        ),
        entry(
            "modelPicker.toggle",
            threads,
            "Choose model and effort",
            &["secondary-shift-m"],
            Box::new(ChooseModel),
        ),
        entry(
            "composer.permissions",
            threads,
            "Choose permissions",
            &["secondary-shift-a"],
            Box::new(ChoosePermissions),
        ),
        entry(
            "composer.mode",
            threads,
            "Toggle plan mode",
            &["secondary-shift-p"],
            Box::new(TogglePlan),
        ),
        entry(
            "composer.workspace",
            threads,
            "Switch between local and new worktree",
            &["secondary-shift-x"],
            Box::new(ToggleWorkspace),
        ),
        entry(
            "navigation.back",
            globe,
            "Go back",
            &["secondary-["],
            Box::new(super::navigation::GoBack),
        ),
        entry(
            "navigation.forward",
            globe,
            "Go forward",
            &["secondary-]"],
            Box::new(super::navigation::GoForward),
        ),
        entry(
            "thread.recent.next",
            threads,
            "Next recent thread",
            &[],
            Box::new(super::navigation::NextRecent),
        ),
        entry(
            "thread.recent.previous",
            threads,
            "Previous recent thread",
            &[],
            Box::new(super::navigation::PreviousRecent),
        ),
        // A keyboard reports Shift and a bracket as the brace, without Shift.
        entry(
            "thread.next",
            threads,
            "Next thread",
            &[next, "secondary-}", "ctrl-tab"],
            Box::new(NextThread),
        ),
        entry(
            "thread.previous",
            threads,
            "Previous thread",
            &[previous, "secondary-{", "ctrl-shift-tab"],
            Box::new(PreviousThread),
        ),
        entry(
            "thread.nextWaiting",
            threads,
            "Next thread that needs you",
            &["secondary-alt-a"],
            Box::new(NextWaiting),
        ),
        entry(
            "thread.last",
            threads,
            "Back to the last thread",
            &["secondary-b"],
            Box::new(LastThread),
        ),
        entry(
            "thread.settle",
            threads,
            "Settle or reopen the thread",
            &["secondary-shift-s"],
            Box::new(SettleThread),
        ),
        entry(
            "thread.undo",
            threads,
            "Undo settling",
            &["secondary-z"],
            Box::new(TakeBack),
        ),
        entry(
            "request.allow",
            threads,
            "Allow what the agent asks for",
            &["secondary-enter"],
            Box::new(AllowRequest),
        ),
        entry(
            "request.deny",
            threads,
            "Deny what the agent asks for",
            &["secondary-d"],
            Box::new(DenyRequest),
        ),
        entry(
            "thread.stop",
            threads,
            "Stop the reply",
            &["secondary-."],
            Box::new(StopReply),
        ),
        entry(
            "pane.right",
            threads,
            "Go to the pane on the right",
            &["secondary-alt-right"],
            Box::new(PaneRight),
        ),
        entry(
            "pane.left",
            threads,
            "Go to the pane on the left",
            &["secondary-alt-left"],
            Box::new(PaneLeft),
        ),
        entry(
            "workspace.focusNext",
            spaces,
            "Next project",
            &["f6", "secondary-f6"],
            Box::new(NextSpace),
        ),
        entry(
            "workspace.focusPrevious",
            spaces,
            "Previous project",
            &["shift-f6", "secondary-shift-f6"],
            Box::new(PreviousSpace),
        ),
        entry(
            "project.edit",
            spaces,
            "Edit project",
            &["secondary-shift-e"],
            Box::new(EditSpace),
        ),
        entry(
            "project.import",
            spaces,
            "Import projects",
            &["secondary-shift-i"],
            Box::new(ImportProjects),
        ),
        #[cfg(target_os = "macos")]
        entry(
            "reading.readAloud",
            reading,
            "Read latest reply aloud or stop",
            &["secondary-shift-r"],
            Box::new(super::voice::ToggleReadAloud),
        ),
        #[cfg(target_os = "macos")]
        entry(
            "reading.pause",
            reading,
            "Pause or resume reading",
            &[],
            Box::new(super::voice::PauseReadAloud),
        ),
        entry(
            "chat.find",
            reading,
            "Find in a thread, file or diff",
            &["secondary-f"],
            Box::new(Find),
        ),
        entry(
            "projectSearch.toggle",
            reading,
            "Find in all threads",
            &["secondary-shift-f"],
            Box::new(FindEverywhere),
        ),
        entry(
            "chat.findNext",
            reading,
            "Next match",
            &["secondary-g"],
            Box::new(FindNext),
        ),
        entry(
            "chat.findPrevious",
            reading,
            "Previous match",
            &["secondary-shift-g"],
            Box::new(FindPrevious),
        ),
        entry(
            "thread.previousTurn",
            reading,
            "Previous prompt",
            &["alt-up"],
            Box::new(EarlierPrompt),
        ),
        entry(
            "thread.nextTurn",
            reading,
            "Next prompt",
            &["alt-down"],
            Box::new(LaterPrompt),
        ),
        entry(
            "reading.pageUp",
            reading,
            "Page up, also in a long request and in Settings",
            &["pageup"],
            Box::new(PageBack),
        ),
        entry(
            "reading.pageDown",
            reading,
            "Page down, also in a long request and in Settings",
            &["pagedown"],
            Box::new(PageOn),
        ),
        entry(
            "reading.start",
            reading,
            "Start of the thread",
            &["secondary-home"],
            Box::new(ToStart),
        ),
        entry(
            "reading.end",
            reading,
            "End of the thread",
            &["secondary-end"],
            Box::new(ToEnd),
        ),
        // The first two are one key on many keyboards, with and without Shift.
        entry(
            "text.larger",
            reading,
            "Larger text",
            &["secondary-+", "secondary-="],
            Box::new(LargerText),
        ),
        entry(
            "text.smaller",
            reading,
            "Smaller text",
            &["secondary--"],
            Box::new(SmallerText),
        ),
        entry(
            "text.reset",
            reading,
            "Usual text size",
            &["secondary-0"],
            Box::new(UsualTextSize),
        ),
        entry(
            "editor.save",
            tools,
            "Save the file in the editor",
            &["secondary-s"],
            Box::new(SaveFile),
        ),
        entry(
            "terminal.toggle",
            tools,
            "Show or hide the terminal",
            &["secondary-j", "ctrl-`"],
            Box::new(ToggleTerminal),
        ),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        entry(
            "browser.open",
            tools,
            "Open browser",
            &["secondary-shift-b"],
            Box::new(super::OpenBrowser),
        ),
        #[cfg(target_os = "macos")]
        entry(
            "composer.snapshot",
            tools,
            "Attach window snapshot",
            &[],
            Box::new(super::snapshots::TakeSnapshot),
        ),
        entry(
            "devices.open",
            tools,
            "Devices",
            &[],
            Box::new(super::OpenDevices),
        ),
        entry(
            "updates.open",
            tools,
            "Updates",
            &[],
            Box::new(super::OpenUpdates),
        ),
        entry(
            "workflows.open",
            tools,
            "Workflows",
            &["secondary-alt-w"],
            Box::new(super::OpenWorkflows),
        ),
        entry(
            "issues.open",
            tools,
            "Issues",
            &["secondary-alt-i"],
            Box::new(super::OpenIssues),
        ),
        entry(
            "repositories.open",
            tools,
            "Repositories",
            &["secondary-alt-r"],
            Box::new(super::OpenRepositories),
        ),
        entry(
            "tools.open",
            tools,
            "Tools and skills",
            &["secondary-alt-m"],
            Box::new(super::OpenTools),
        ),
        entry(
            "visuals.open",
            tools,
            "Visuals",
            &["secondary-alt-v"],
            Box::new(super::OpenRenders),
        ),
        entry(
            "board.open",
            tools,
            "Message board",
            &["secondary-alt-b"],
            Box::new(super::OpenBoard),
        ),
        entry(
            "schedules.open",
            tools,
            "Scheduled tasks",
            &[],
            Box::new(super::OpenSchedules),
        ),
        entry(
            "sidebar.toggle",
            tools,
            "Show or hide the sidebar",
            &["secondary-alt-s"],
            Box::new(ToggleSidebar),
        ),
        entry(
            "environment.switch",
            globe,
            "Switch between local projects and a T3 Code server",
            &["secondary-shift-h"],
            Box::new(super::server::SwitchEnvironment),
        ),
        entry(
            "commandPalette.toggle",
            globe,
            "Search and commands",
            &["secondary-k"],
            Box::new(OpenCommands),
        ),
        entry(
            "settings.open",
            globe,
            "Settings",
            &["secondary-,"],
            Box::new(OpenSettings),
        ),
        entry(
            "settings.keyboard",
            globe,
            "Keyboard shortcuts",
            &["secondary-/"],
            Box::new(ShowShortcuts),
        ),
        entry(
            "window.close",
            globe,
            "Close the window",
            &["secondary-w"],
            Box::new(CloseWindow),
        ),
        entry(
            "app.quit",
            globe,
            "Quit Globe ADE",
            &["secondary-q"],
            Box::new(Quit),
        ),
        entry(
            "terminal.new",
            terminal,
            "New terminal",
            &[in_shell("secondary-n", "ctrl-alt-n")],
            Box::new(NewTerminal),
        ),
        entry(
            "terminal.close",
            terminal,
            "Close active terminal",
            &[in_shell("secondary-w", "ctrl-alt-w")],
            Box::new(CloseTerminal),
        ),
        entry(
            "terminal.split",
            terminal,
            "Split side by side",
            &[in_shell("secondary-d", "ctrl-alt-d")],
            Box::new(SplitTerminal),
        ),
        entry(
            "terminal.splitVertical",
            terminal,
            "Split above and below",
            &[in_shell("secondary-shift-d", "ctrl-alt-shift-d")],
            Box::new(StackTerminal),
        ),
        entry(
            "terminal.next",
            terminal,
            "Next terminal",
            &[in_shell("secondary-}", "ctrl-alt-]")],
            Box::new(NextTerminal),
        ),
        entry(
            "terminal.previous",
            terminal,
            "Previous terminal",
            &[in_shell("secondary-{", "ctrl-alt-[")],
            Box::new(PreviousTerminal),
        ),
        #[cfg(target_os = "macos")]
        entry(
            "terminal.clear",
            terminal,
            "Clear terminal",
            &["secondary-k"],
            Box::new(crate::terminal::ClearTerminal),
        ),
        entry(
            "terminal.pageUp",
            terminal,
            "Scroll up one page",
            &["shift-pageup"],
            Box::new(TerminalPageUp),
        ),
        entry(
            "terminal.pageDown",
            terminal,
            "Scroll down one page",
            &["shift-pagedown"],
            Box::new(TerminalPageDown),
        ),
        entry(
            "terminal.start",
            terminal,
            "Start of terminal output",
            &["secondary-shift-home"],
            Box::new(TerminalStart),
        ),
        entry(
            "terminal.end",
            terminal,
            "Latest terminal output",
            &["secondary-shift-end"],
            Box::new(TerminalEnd),
        ),
        entry(
            "terminal.selectAll",
            terminal,
            "Select all terminal output",
            &[in_shell("secondary-a", "ctrl-shift-a")],
            Box::new(SelectTerminalOutput),
        ),
    ];
    let projects = [
        ("project.jump.1", "Go to project 1", "secondary-alt-1"),
        ("project.jump.2", "Go to project 2", "secondary-alt-2"),
        ("project.jump.3", "Go to project 3", "secondary-alt-3"),
        ("project.jump.4", "Go to project 4", "secondary-alt-4"),
        ("project.jump.5", "Go to project 5", "secondary-alt-5"),
        ("project.jump.6", "Go to project 6", "secondary-alt-6"),
        ("project.jump.7", "Go to project 7", "secondary-alt-7"),
        ("project.jump.8", "Go to project 8", "secondary-alt-8"),
        ("project.jump.9", "Go to project 9", "secondary-alt-9"),
    ];
    commands.extend(
        projects
            .into_iter()
            .enumerate()
            .map(|(slot, (command, name, key))| {
                entry(command, spaces, name, &[key], Box::new(ProjectSlot(slot)))
            }),
    );
    let thread_slots = [
        ("thread.jump.1", "Go to thread 1", "secondary-1"),
        ("thread.jump.2", "Go to thread 2", "secondary-2"),
        ("thread.jump.3", "Go to thread 3", "secondary-3"),
        ("thread.jump.4", "Go to thread 4", "secondary-4"),
        ("thread.jump.5", "Go to thread 5", "secondary-5"),
        ("thread.jump.6", "Go to thread 6", "secondary-6"),
        ("thread.jump.7", "Go to thread 7", "secondary-7"),
        ("thread.jump.8", "Go to thread 8", "secondary-8"),
        ("thread.jump.9", "Go to thread 9", "secondary-9"),
    ];
    commands.extend(
        thread_slots
            .into_iter()
            .enumerate()
            .map(|(slot, (command, name, key))| {
                entry(
                    command,
                    threads,
                    name,
                    &[key],
                    Box::new(super::navigation::ThreadSlot(slot)),
                )
            }),
    );
    commands.extend(composer::shortcuts());
    commands.extend(panels::shortcuts());
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    preview::extend(&mut commands);
    commands
}

pub(super) fn bind(cx: &mut App) {
    keymap::install(&keymap::Overrides::default(), cx);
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

struct Row<'a> {
    command: Option<&'a str>,
    what: &'a str,
    keys: Vec<String>,
}

/// Every shortcut, by section.
fn catalog<'a>(
    cx: &App,
    scripts: &'a std::collections::BTreeMap<String, String>,
) -> Vec<(&'static str, Vec<Row<'a>>)> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut sections: Vec<_> = SECTIONS.map(|name| (name, Vec::new())).into();
    let mut entries = table(cx.platform_info().os == OperatingSystem::Linux);
    if !scripts.is_empty() {
        sections.push(("Project actions", Vec::new()));
        entries.extend(scripts.iter().filter_map(|(id, title)| {
            let mut entry = script_entry(id)?;
            entry.what = title;
            Some(entry)
        }));
    }
    for shortcut in entries {
        let bindings = keymap.bindings_for_action(shortcut.action.as_ref()).rev();
        let mut keys: Vec<String> = Vec::new();
        for key in bindings.filter_map(format) {
            // One key can be bound for more than one place.
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let place = sections
            .iter()
            .position(|(name, _)| *name == shortcut.section);
        sections[place.unwrap_or_default()].1.push(Row {
            command: Some(shortcut.command),
            what: shortcut.what,
            keys,
        });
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
        Row {
            command: None,
            what,
            keys: vec![Kbd::format(&key)],
        }
    }));
    if !scripts.is_empty() {
        sections.rotate_right(1);
    }
    sections
}

#[cfg(test)]
type BoundRow = (&'static str, Vec<String>);

#[cfg(test)]
pub(super) fn list(cx: &App) -> Vec<(&'static str, Vec<BoundRow>)> {
    static EMPTY: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    catalog(cx, &EMPTY)
        .into_iter()
        .map(|(name, rows)| {
            (
                name,
                rows.into_iter()
                    .filter(|r| !r.keys.is_empty())
                    .map(|r| (r.what, r.keys))
                    .collect(),
            )
        })
        .collect()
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

#[cfg(target_os = "macos")]
pub(super) fn key_matches(action: &dyn Action, released: &str, cx: &App) -> bool {
    cx.key_bindings()
        .borrow()
        .bindings_for_action(action)
        .any(|binding| {
            binding
                .keystrokes()
                .first()
                .is_some_and(|key| key.key().eq_ignore_ascii_case(released))
        })
}

#[cfg(target_os = "macos")]
pub(super) fn modifiers_match(action: &dyn Action, pressed: &Modifiers, cx: &App) -> bool {
    cx.key_bindings()
        .borrow()
        .bindings_for_action(action)
        .any(|binding| {
            binding
                .keystrokes()
                .first()
                .is_some_and(|key| key.modifiers() == pressed)
        })
}

pub(super) fn space_label(index: usize, cx: &App) -> String {
    label(&ProjectSlot(index), cx)
}
