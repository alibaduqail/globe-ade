use super::{
    Row, catalog, chord, keymap, lookup,
    profile::{Edit, Profile, Resolved},
};
use crate::{
    press::{Fixed, Serial},
    shell::{Panel, Shell, refresh_menus},
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::shell) struct Shortcuts {
    profile: Profile,
    current: Resolved,
    conflicts: BTreeMap<String, String>,
    editor: Option<Editor>,
    filter: Option<Entity<InputState>>,
    loading: bool,
    blocked: bool,
    writing: Option<Task<()>>,
    revision: usize,
    problem: Option<&'static str>,
}

struct Editor {
    command: String,
    order: Option<usize>,
    field: Entity<InputState>,
    error: Option<String>,
}

impl Shortcuts {
    pub(super) fn reserved_script_ids(&self) -> impl Iterator<Item = &str> {
        self.profile.script_ids()
    }

    pub(super) fn script_bindings(&self) -> impl Iterator<Item = &str> {
        self.current
            .bindings
            .keys()
            .filter_map(|command| super::script_id::parse(command))
    }

    pub(in crate::shell) fn cancel_edit(&mut self) {
        self.editor = None;
        self.filter = None;
    }

    fn apply(&mut self, profile: Profile, cx: &mut App) {
        let had_changes = !self.current.bindings.is_empty();
        self.current = profile.resolve(cx.platform_info().os == OperatingSystem::Linux);
        self.current.ignored += keymap::protect_controls(&mut self.current.bindings, cx);
        self.profile = profile;
        if !had_changes && self.current.bindings.is_empty() {
            return;
        }
        keymap::install(&self.current.bindings, cx);
        self.conflicts = keymap::entries(&self.current.bindings, cx)
            .iter()
            .filter_map(|entry| {
                let keys = self.current.bindings.get(entry.command)?;
                let issue = keys.iter().find_map(|custom| {
                    keymap::conflict(entry, Some(&custom.key), custom.condition.as_ref(), cx)
                })?;
                Some((entry.command.to_owned(), issue))
            })
            .collect();
        refresh_menus(cx);
    }
}

impl Shell {
    pub(in crate::shell) fn load_shortcuts(&mut self, cx: &mut Context<Self>) {
        if self.shortcuts.loading || self.shortcuts.writing.is_some() {
            return;
        }
        let Some(path) = self
            .preferences
            .as_ref()
            .map(|p| p.with_file_name("keybindings.json"))
        else {
            return;
        };
        self.shortcuts.loading = true;
        let read = cx.background_spawn(async move { Profile::read(&path) });
        cx.spawn(async move |shell, cx| {
            let result = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let state = &mut shell.shortcuts;
                state.loading = false;
                state.blocked = result.is_err();
                state.problem = if state.blocked {
                    Some("Couldn’t read keybindings.json. Using the built-in shortcuts. Repair the file and reload to edit shortcuts.")
                } else { None };
                state.apply(result.unwrap_or_default(), cx);
                #[cfg(target_os = "macos")]
                shell.recheck_snapshot_shortcut(cx);
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                shell.refresh_browser_shortcuts(cx);
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(in crate::shell) fn start_shortcut_edit(
        &mut self,
        command: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel != Some(Panel::Shortcuts) || self.shortcuts.loading || self.shortcuts.blocked
        {
            return;
        }
        let linux = cx.platform_info().os == OperatingSystem::Linux;
        let Some(entry) = lookup(command, linux) else {
            return;
        };
        let order = self
            .shortcuts
            .current
            .bindings
            .get(command)
            .and_then(|keys| keys.last())
            .map(|k| k.order);
        let active = match self.shortcuts.current.bindings.get(command) {
            Some(change) => change.last().map(|a| a.key.as_str()),
            None => entry.keys.first().copied(),
        };
        let field = cx.new(|cx| {
            let mut field = InputState::new(w, cx).placeholder("mod+shift+y");
            if let Some(active) = active {
                field.set_value(chord::portable(active), w, cx);
            }
            field
        });
        cx.subscribe_in(&field, w, |s, field, e: &InputEvent, w, cx| {
            if let Some(edit) = &mut s.shortcuts.editor
                && edit.field == *field
            {
                match e {
                    InputEvent::PressEnter { .. } => {
                        s.save_shortcut(Edit::Set(field.read(cx).value().trim().into()), w, cx)
                    }
                    InputEvent::Change if edit.error.take().is_some() => cx.notify(),
                    _ => {}
                }
            }
        })
        .detach();
        field.focus_handle(cx).focus(w, cx);
        field.update(cx, |field, cx| field.select_all(w, cx));
        self.shortcuts.editor = Some(Editor {
            command: command.to_owned(),
            order,
            field,
            error: None,
        });
        cx.notify();
    }

    fn select_shortcut_context(
        &mut self,
        (field, order): &(EntityId, Serial),
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self
            .shortcuts
            .editor
            .as_mut()
            .filter(|edit| edit.field.entity_id() == *field)
        else {
            return;
        };
        let Some(key) = self
            .shortcuts
            .current
            .bindings
            .get(&editor.command)
            .and_then(|keys| keys.iter().find(|key| key.order == order.0))
        else {
            return;
        };
        editor.order = Some(key.order);
        editor.error = None;
        editor.field.focus_handle(cx).focus(w, cx);
        editor.field.update(cx, |field, cx| {
            field.set_value(chord::portable(&key.key), w, cx);
            field.select_all(w, cx);
        });
        cx.notify();
    }

    fn save_shortcut(&mut self, edit: Edit, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        let snapshot = self.snapshot_shortcut();
        let Some(editor) = self.shortcuts.editor.as_mut() else {
            return;
        };
        let linux = cx.platform_info().os == OperatingSystem::Linux;
        let Some(entry) = lookup(&editor.command, linux) else {
            return;
        };
        editor.error = match &edit {
            Edit::Unassign => None,
            Edit::Reset => keymap::conflict(&entry, None, None, cx),
            Edit::Set(input) => match chord::for_command(entry.command, input, linux) {
                #[cfg(target_os = "macos")]
                Ok(key) if snapshot == Some(key.as_str()) => {
                    Some("This is the global SnapShots shortcut. Choose a different key or turn it off in SnapShots.".into())
                }
                Ok(key) => {
                    let condition = self.shortcuts.current.bindings.get(entry.command)
                        .and_then(|keys| keys.iter().find(|key| Some(key.order) == editor.order))
                        .and_then(|custom| custom.condition.as_ref());
                    keymap::conflict(&entry, Some(&key), condition, cx)
                },
                Err(message) => Some(message.into()),
            },
        };
        if editor.error.is_some() {
            editor.field.focus_handle(cx).focus(w, cx);
            cx.notify();
            return;
        }
        let mut profile = self.shortcuts.profile.clone();
        profile.edit(&editor.command, edit, editor.order);
        let state = &mut self.shortcuts;
        state.editor = None;
        state.problem = None;
        state.apply(profile.clone(), cx);
        if let Some(path) = self
            .preferences
            .as_ref()
            .map(|p| p.with_file_name("keybindings.json"))
        {
            let previous = state.writing.take();
            state.revision += 1;
            let revision = state.revision;
            state.writing = Some(cx.spawn(async move |shell, cx| {
                if let Some(pending) = previous {
                    pending.await;
                }
                let result = cx
                    .background_spawn(async move { profile.write(&path) })
                    .await;
                let _ = shell.update(cx, |shell, cx| {
                    if shell.shortcuts.revision == revision {
                        shell.shortcuts.writing = None;
                        shell.shortcuts.problem = result.err().map(
                            |_| "Couldn’t save keybindings.json. Changes apply until you quit.",
                        );
                        cx.notify();
                    }
                });
            }));
        } else {
            state.problem = Some("No local profile is available. Changes apply until you quit.");
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.refresh_browser_shortcuts(cx);
        w.focus(&self.focus, cx);
        cx.notify();
    }

    fn filter_shortcuts(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let filter = cx.new(|cx| InputState::new(w, cx).placeholder("Search commands or keys"));
        cx.subscribe(&filter, |s, field, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && s.shortcuts.filter.as_ref() == Some(&field) {
                s.shortcuts.editor = None;
                cx.notify();
            }
        })
        .detach();
        filter.focus_handle(cx).focus(w, cx);
        self.shortcuts.filter = Some(filter);
        cx.notify();
    }

    pub(in crate::shell) fn shortcuts_panel(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.shortcuts;
        let filter = state.filter.as_ref();
        let query = filter
            .map(|field| field.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let mut list = column()
            .debug_selector(|| "shortcuts-list".into())
            .gap(px(18.))
            .child(
                row()
                    .child(hint("Select a shortcut to change or unassign it.").flex_1())
                    .when(filter.is_none(), |d| {
                        d.child(
                            button("shortcuts-search", "Search")
                                .small()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|s, _, w, cx| s.filter_shortcuts(w, cx))),
                        )
                    })
                    .when(self.preferences.is_some(), |d| {
                        d.child(
                            button("shortcuts-reload", "Reload")
                                .small()
                                .quiet()
                                .when(state.loading || state.writing.is_some(), |b| {
                                    b.off("Updating shortcuts…")
                                })
                                .acts_on(Fixed)
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.shortcuts.cancel_edit();
                                    w.focus(&s.focus, cx);
                                    s.load_shortcuts(cx);
                                })),
                        )
                    }),
            )
            .when_some(filter, |d, filter| {
                d.child(
                    row()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(filter).aria_label("Search shortcuts").w_full()),
                        )
                        .child(
                            button("shortcuts-clear", "Clear")
                                .small()
                                .quiet()
                                .acts_on(filter.entity_id())
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.shortcuts.cancel_edit();
                                    w.focus(&s.focus, cx);
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when_some(state.problem, |d, message| {
                d.child(hint(message).text_color(ui::DANGER))
            })
            .when(state.current.ignored != 0, |d| {
                d.child(hint(format!(
                    "Skipped {} invalid or unsupported rules in keybindings.json.",
                    state.current.ignored
                )))
            });
        let mut matches = 0;
        let scripts = self.script_rows(cx);
        for (section, entries) in catalog(cx, &scripts) {
            let visible = entries.into_iter().filter(|r| {
                query.is_empty()
                    || section.to_lowercase().contains(&query)
                    || r.what.to_lowercase().contains(&query)
                    || r.command
                        .is_some_and(|id| id.to_lowercase().contains(&query))
                    || r.keys.iter().any(|k| k.to_lowercase().contains(&query))
                    || (r.keys.is_empty() && "unassigned".contains(&query))
            });
            let mut group = column().child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .pb(px(4.))
                    .child(section),
            );
            let mut empty = true;
            for entry in visible {
                group = group.child(state.row(entry, cx));
                matches += 1;
                empty = false;
            }
            if !empty {
                list = list.child(group);
            }
        }
        list.when(matches == 0, |d| d.child(hint("No matching shortcuts.")))
            .when(cx.platform_info().os == OperatingSystem::Linux, |d| d.child(hint(
                "In a terminal, programs keep their usual Control keys. Globe’s additional shortcuts are listed alongside the main ones."
            )))
    }
}

fn column() -> Div {
    div().w_full().flex().flex_col()
}

fn row() -> Div {
    div().w_full().flex().items_center().gap(px(8.)).flex_wrap()
}

fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .whitespace_normal()
        .text_size(ui::pt(12.))
        .text_color(ui::MUTED)
        .child(text.into())
}

impl Shortcuts {
    fn row(&self, entry: Row, cx: &Context<Shell>) -> Div {
        let mut line = row().child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_color(ui::TEXT)
                        .whitespace_normal()
                        .child(entry.what.to_owned()),
                )
                .when_some(entry.command, |d, id| d.child(hint(id.to_owned()))),
        );
        let keys = if entry.keys.is_empty() {
            "Unassigned".to_owned()
        } else {
            entry.keys.join("   ")
        };
        if let Some(command) = entry.command {
            let selected = self.editor.as_ref().is_some_and(|e| e.command == command);
            line = line.child(
                button(format!("shortcut-{command}"), keys.clone())
                    .name(format!("Edit shortcut for {}. {keys}", entry.what))
                    .small()
                    .selected(selected)
                    .when(self.loading || self.blocked, |b| {
                        b.off("Load keybindings.json before editing.")
                    })
                    .acts_on(command.to_owned())
                    .on_click(cx.listener(|s, command: &String, w, cx| {
                        s.start_shortcut_edit(command, w, cx)
                    })),
            );
        } else {
            line = line.child(hint(keys));
        }
        let mut content = column()
            .gap(px(8.))
            .py(px(7.))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(line);
        if let Some(warning) = entry.command.and_then(|id| self.conflicts.get(id)) {
            content = content.child(hint(warning.clone()).text_color(ui::WARNING));
        }
        if let Some(edit) = &self.editor
            && Some(edit.command.as_str()) == entry.command
        {
            let keys = self.current.bindings.get(&edit.command);
            let script = super::script_id::parse(&edit.command).is_some();
            if script && let Some(keys) = keys {
                if keys.len() > 1 {
                    content = content.child(row().children(keys.iter().map(|key| {
                        let label = self.profile.when(key.order).unwrap_or("All contexts");
                        button(
                            ("shortcut-scope", key.order),
                            format!("{} · {label}", chord::portable(&key.key)),
                        )
                        .small()
                        .quiet()
                        .selected(edit.order == Some(key.order))
                        .acts_on((edit.field.entity_id(), Serial(key.order)))
                        .on_click(cx.listener(Shell::select_shortcut_context))
                    })));
                } else if let Some(when) = edit.order.and_then(|order| self.profile.when(order)) {
                    content = content.child(hint(format!("Applies when {when}")));
                }
            }
            let reset = keys.is_some_and(|keys| !script || keys.len() != 1);
            content = content.child(edit.view(!entry.keys.is_empty(), reset, cx));
        }
        content
    }
}

impl Editor {
    fn view(&self, assigned: bool, modified: bool, cx: &Context<Shell>) -> Div {
        let field = self.field.entity_id();
        let reset = if super::script_id::parse(&self.command).is_some() {
            "Clear all shortcuts"
        } else {
            "Reset to default"
        };
        let cancel = |s: &mut Shell, w: &mut Window, cx: &mut Context<Shell>| {
            s.shortcuts.editor = None;
            w.focus(&s.focus, cx);
            cx.notify();
        };
        column().gap(px(9.))
            // PressEnter submitted the edit. Passing Enter to the platform would
            // immediately clear a conflict as though the user kept typing.
            .on_action(|_: &gpui_component::input::Enter, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(move |s, _: &Escape, w, cx| {
                cx.stop_propagation();
                cancel(s, w, cx);
            }))
            .child(hint("Type one shortcut using + between keys. Use mod for Command on Mac or Control on Linux."))
            .child(row()
                .child(div().flex_1().min_w(px(135.)).child(Input::new(&self.field).aria_label("New shortcut").w_full()))
                .child(button("shortcut-save", "Save").small().main().acts_on(field)
                    .on_click(cx.listener(|s: &mut Shell, id, w, cx| {
                        if let Some(edit) = &s.shortcuts.editor && edit.field.entity_id() == *id {
                            let key = edit.field.read(cx).value().trim().to_owned();
                            s.save_shortcut(Edit::Set(key), w, cx);
                        }
                    })))
                .child(button("shortcut-cancel", "Cancel").small().quiet().acts_on(field)
                    .on_click(cx.listener(move |s, _, w, cx| cancel(s, w, cx)))))
            .when_some(self.error.as_ref(), |d, error| d.child(ui::said("shortcut-problem", Role::Alert, error)
                .debug_selector(|| "shortcut-conflict".into()).child(hint(error.clone()).text_color(ui::DANGER))))
            .when(assigned || modified, |d| d.child(row()
                .when(assigned, |r| r.child(button("shortcut-unassign", "Unassign").small().quiet()
                    .acts_on(field).on_click(cx.listener(|s, _, w, cx| s.save_shortcut(Edit::Unassign, w, cx)))))
                .when(modified, |r| r.child(button("shortcut-reset", reset).small()
                    .acts_on(field).on_click(cx.listener(|s, _, w, cx| s.save_shortcut(Edit::Reset, w, cx)))))))
    }
}
