//! Compile each user's shortcuts with the same focus rules as the built-ins.
use super::{RunScript, Shortcut, script_entry, table};
use crate::document::SaveFile;
use gpui::{App, KeyBinding, KeyBindingContextPredicate, KeyBindingMetaIndex, OperatingSystem};
use std::{collections::BTreeMap, rc::Rc};

const ORBIT: KeyBindingMetaIndex = KeyBindingMetaIndex(u32::from_be_bytes(*b"ORBT"));

fn overlap(a: &KeyBinding, b: &KeyBinding) -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some(overlap) = super::preview::overlap(a, b) {
        return overlap;
    }
    let (Some(a), Some(b)) = (a.predicate(), b.predicate()) else {
        return true;
    };
    [
        &["Window"][..],
        &["TerminalTabs", "Terminal"],
        &["RightPanelOpen", "TerminalTabs", "Terminal"],
        &["RightPanelOpen", "Conversation", "Input"],
        &["RightPanelOpen", "Input"],
        &["Terminal"],
        &["Conversation", "Input"],
        &["Conversation", "ModelPicker", "Input"],
        &["Conversation", "QueueEdit", "Input"],
        &["ModelPicker", "Input"],
        &["RemoteDraft", "Input"],
        &["WorkspaceEditor", "Input"],
        &["Input"],
    ]
    .iter()
    .any(|names| {
        let stack: Vec<_> = names
            .iter()
            .map(|name| gpui::KeyContext::parse(name).expect("static Globe focus context"))
            .collect();
        a.depth_of(&stack).is_some() && b.depth_of(&stack).is_some()
    })
}

/// Check the effective bindings, including aliases such as the Linux terminal alternatives.
pub(super) fn conflict(
    entry: &Shortcut,
    key: Option<&str>,
    condition: Option<&KeyBindingContextPredicate>,
    cx: &App,
) -> Option<String> {
    let proposed = match key {
        Some(key) => compile(entry, &[key], condition, cx),
        None => bindings(entry, &entry.keys, cx),
    };
    let map = cx.key_bindings();
    let map = map.borrow();
    let entries = table(cx.platform_info().os == OperatingSystem::Linux);
    let mut control = None;
    let defaults = bindings(entry, &entry.keys, cx);
    for candidate in &proposed {
        let key = candidate.keystrokes().first()?;
        let own_default = defaults.iter().any(|b| b.keystrokes().first() == Some(key));
        for other in map.bindings() {
            if other.action().partial_eq(entry.action.as_ref())
                || other.keystrokes().first() != Some(key)
            {
                continue;
            }
            let label = super::format(candidate)?;
            if other.meta() != Some(ORBIT) {
                if !own_default && overlap(candidate, other) {
                    control = Some(format!(
                        "{label} is already used by a built-in control. Choose another shortcut."
                    ));
                }
                continue;
            }
            if let Some(RunScript(id)) = other.action().as_any().downcast_ref::<RunScript>() {
                if overlap(candidate, other) {
                    return Some(format!(
                        "{label} is also assigned to script.{id}.run. Choose another shortcut."
                    ));
                }
                continue;
            }
            let Some(owner) = entries
                .iter()
                .find(|s| other.action().partial_eq(s.action.as_ref()))
            else {
                continue;
            };
            // Some built-ins intentionally share a key (e.g. New Thread and
            // New Terminal). Reset may restore that pair, but no new overlap.
            if own_default
                && bindings(owner, &owner.keys, cx)
                    .iter()
                    .any(|b| b.keystrokes().first() == Some(key))
            {
                continue;
            }
            if overlap(candidate, other) {
                return Some(format!(
                    "{label} is also assigned to “{}”. Unassign it there or choose another shortcut.",
                    owner.what
                ));
            }
        }
    }
    control
}

#[derive(Clone)]
pub(super) struct Assignment {
    pub key: String,
    pub order: usize,
    pub condition: Option<KeyBindingContextPredicate>,
}

pub(super) type Overrides = BTreeMap<String, Vec<Assignment>>;

pub(super) fn protect_controls(changes: &mut Overrides, cx: &App) -> usize {
    let map = cx.key_bindings();
    let map = map.borrow();
    let entries = table(cx.platform_info().os == OperatingSystem::Linux);
    let mut skipped = 0;
    changes.retain(|id, assignments| {
        if assignments.is_empty() {
            return true;
        }
        let script = script_entry(id);
        let Some(entry) = script
            .as_ref()
            .or_else(|| entries.iter().find(|e| e.command == id))
        else {
            skipped += assignments.len();
            return false;
        };
        let defaults = bindings(entry, &entry.keys, cx);
        let before = assignments.len();
        assignments.retain(|assignment| {
            compile(entry, &[&assignment.key], assignment.condition.as_ref(), cx)
                .iter()
                .all(|binding| {
                    let key = binding.keystrokes().first();
                    defaults.iter().any(|b| b.keystrokes().first() == key)
                        || !map.bindings().any(|other| {
                            other.meta() != Some(ORBIT)
                                && other.keystrokes().first() == key
                                && overlap(binding, other)
                        })
                })
        });
        skipped += before - assignments.len();
        !assignments.is_empty()
    });
    skipped
}

pub(super) fn entries<'a>(changes: &'a Overrides, cx: &App) -> Vec<Shortcut<'a>> {
    let mut entries = table(cx.platform_info().os == OperatingSystem::Linux);
    entries.extend(changes.keys().filter_map(|id| script_entry(id)));
    entries
}

pub(super) fn install(changes: &Overrides, cx: &mut App) {
    let mut next = Vec::new();
    let commands = entries(changes, cx);
    let mut assigned = Vec::new();
    for shortcut in &commands {
        if let Some(keys) = changes.get(shortcut.command) {
            assigned.extend(keys.iter().map(|key| (shortcut, key)));
        } else {
            next.extend(bindings(shortcut, &shortcut.keys, cx));
        }
    }
    assigned.sort_by_key(|(_, custom)| custom.order);
    for (shortcut, custom) in assigned {
        next.extend(compile(
            shortcut,
            &[&custom.key],
            custom.condition.as_ref(),
            cx,
        ));
    }
    let keymap = cx.key_bindings();
    let mut current = keymap.borrow_mut();
    let position = current.bindings().position(|b| b.meta() == Some(ORBIT));
    if let Some(position) = position {
        // GPUI has no selective removal API. Preserve bindings from before
        // and after Globe's block, including their order and metadata.
        let mut all: Vec<_> = current
            .bindings()
            .filter(|b| b.meta() != Some(ORBIT))
            .cloned()
            .collect();
        all.splice(position..position, next);
        current.clear();
        next = all;
    }
    drop(current);
    cx.bind_keys(next);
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
    ("secondary-alt-s", None),
    // The end of what is typed, which closes a shell.
    ("secondary-d", None),
    ("secondary-z", None),
    ("secondary-/", None),
];

fn bindings(shortcut: &Shortcut, keys: &[&str], cx: &App) -> Vec<KeyBinding> {
    compile(shortcut, keys, None, cx)
}

fn compile(
    shortcut: &Shortcut,
    keys: &[&str],
    condition: Option<&KeyBindingContextPredicate>,
    cx: &App,
) -> Vec<KeyBinding> {
    let linux = cx.platform_info().os == OperatingSystem::Linux;
    let context = |text| KeyBindingContextPredicate::parse(text).expect("a valid context");
    let (inside, outside) = (Rc::new(context("Terminal")), Rc::new(context("!Terminal")));
    // A field has its own use for some of the keys that move through the thread.
    // The composer is too short to need them.
    let composer = Rc::new(context("Conversation > Input"));
    let editor = Rc::new(context("WorkspaceEditor"));
    // A global window action ranks at the focus leaf. Match these ancestors
    // at that same depth so Cmd+W closes a terminal or tab before its window.
    let tabs = Rc::new(context("!(!TerminalTabs)"));
    let mut bindings = Vec::new();
    // `label` reads the last one.
    for &keys in keys.iter().rev() {
        let taken = TERMINAL.iter().find(|(taken, _)| linux && *taken == keys);
        // In the terminal, the key stands in for another one.
        let held = keys.replace("secondary-", "ctrl-");
        let mut instead = TERMINAL.iter().filter_map(|(_, instead)| *instead);
        let lent = linux && instead.any(|instead| instead == held);
        // Without Command or Control, a key is for the program on any system.
        let bare = !keys.contains("secondary-") && !keys.contains("ctrl-");
        let mut bind = |keys: &str, context: Option<Rc<KeyBindingContextPredicate>>| {
            let context = match (context, condition) {
                (Some(scope), Some(extra)) => Some(Rc::new(KeyBindingContextPredicate::And(
                    Box::new((*scope).clone()),
                    Box::new(extra.clone()),
                ))),
                (None, Some(extra)) => Some(Rc::new(extra.clone())),
                (context, None) => context,
            };
            // macOS moves these to a key that the keyboard has.
            let moves = keys.ends_with(['{', '}', '`', '/']);
            let action = shortcut.action.boxed_clone();
            let binding = KeyBinding::load(keys, action, context, moves, None, cx);
            bindings.push(binding.expect("validated shortcut").with_meta(ORBIT));
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if shortcut.command.starts_with("preview.") && shortcut.command != "preview.toggle" {
            bind(keys, Some(Rc::new(context("BrowserPreview"))));
            continue;
        }
        if let Some(scope) = super::composer::scope(shortcut.command) {
            bind(keys, Some(Rc::new(context(scope))));
            continue;
        }
        if matches!(shortcut.command, "navigation.back" | "navigation.forward") {
            bind(keys, Some(outside.clone()));
            continue;
        }
        if matches!(shortcut.command, "rightPanel.new" | "rightPanel.close") {
            bind(
                keys,
                Some(Rc::new(context(
                    "!(!RightPanelOpen) && !Terminal && !TerminalTabs",
                ))),
            );
            continue;
        }
        if matches!(
            shortcut.command,
            "threadPanel.toggle" | "filePicker.toggle" | "diff.toggle"
        ) {
            bind(keys, Some(outside.clone()));
            continue;
        }
        if shortcut.section == "Terminal" {
            let grid = matches!(
                shortcut.command,
                "terminal.clear"
                    | "terminal.pageUp"
                    | "terminal.pageDown"
                    | "terminal.start"
                    | "terminal.end"
                    | "terminal.selectAll"
            );
            bind(keys, Some(if grid { inside.clone() } else { tabs.clone() }));
            continue;
        }
        #[cfg(target_os = "macos")]
        if shortcut
            .action
            .as_any()
            .is::<crate::shell::voice::ToggleVoice>()
        {
            bind(
                keys,
                Some(Rc::new(context(
                    "(Conversation > Input) || (RemoteDraft > Input)",
                ))),
            );
            continue;
        }
        if shortcut.action.as_any().is::<SaveFile>() {
            bind(keys, Some(editor.clone()));
            continue;
        }
        if shortcut
            .action
            .as_any()
            .is::<crate::shell::stash::StashPrompt>()
            || shortcut
                .action
                .as_any()
                .is::<crate::shell::SendBackground>()
            || shortcut.action.as_any().is::<crate::shell::DelegateDraft>()
        {
            bind(keys, Some(composer.clone()));
            continue;
        }
        if let Some((_, Some(instead))) = taken {
            bind(instead, Some(inside.clone()));
        }
        if shortcut.section == "Reading" {
            bind(keys, Some(composer.clone()));
        }
        let elsewhere = bare || lent || taken.is_some();
        if shortcut.command.starts_with("thread.jump.")
            || shortcut.command.starts_with("project.jump.")
        {
            let scope = if elsewhere {
                "!ModelPicker && !Terminal"
            } else {
                "!ModelPicker"
            };
            bind(keys, Some(Rc::new(context(scope))));
        } else {
            bind(keys, elsewhere.then(|| outside.clone()));
        }
    }
    bindings
}
