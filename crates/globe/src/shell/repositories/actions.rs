use super::{
    view::{column, hint, row},
    *,
};
use crate::environment::project_config::{Script, ScriptIcon, save_script};
use globe_core::runtime::repositories::actions::Approval;
use gpui_component::input::{Textarea, TextareaState};

impl crate::press::Subject for ScriptIcon {}

#[derive(Default)]
pub(super) struct Settings {
    editor: Option<Editor>,
    removing: Option<Script>,
    approving: Option<Script>,
    saving: bool,
    error: Option<&'static str>,
}

struct Editor {
    previous: Option<Script>,
    template: Script,
    name: Entity<InputState>,
    command: Entity<TextareaState>,
    preview: Entity<InputState>,
}

impl Editor {
    fn value(&self, cx: &App) -> Script {
        let preview = self.preview.read(cx).value().trim().to_owned();
        Script {
            name: self.name.read(cx).value().to_string(),
            command: self.command.read(cx).value().to_string(),
            preview_url: (!preview.is_empty()).then_some(preview),
            ..self.template.clone()
        }
    }
}

impl Shell {
    fn edit_action(
        &mut self,
        script: Option<Script>,
        existing: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self.repositories.actions.as_mut() else {
            return;
        };
        let template = script.unwrap_or_else(|| Script {
            id: None,
            name: String::new(),
            command: String::new(),
            icon: ScriptIcon::Play,
            preview_url: None,
            auto_open_preview: false,
            run_on_worktree_create: false,
            asynchronous: true,
            run_on_settle: false,
            stop_on_settle: false,
        });
        let name = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("Action name")
                .default_value(template.name.clone())
        });
        let command = cx.new(|cx| {
            TextareaState::new(w, cx)
                .placeholder("Shell command")
                .default_value(template.command.clone())
        });
        let preview = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("Preview URL (optional)")
                .default_value(template.preview_url.clone().unwrap_or_default())
        });
        for field in [&name, &preview] {
            cx.subscribe(field, |_, _, _: &InputEvent, cx| cx.notify())
                .detach();
        }
        cx.subscribe(&command, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        name.focus_handle(cx).focus(w, cx);
        settings.editor = Some(Editor {
            previous: existing.then(|| template.clone()),
            template,
            name,
            command,
            preview,
        });
        settings.removing = None;
        settings.error = None;
        cx.notify();
    }

    fn save_action(&mut self, id: EntityId, script: &Script, cx: &mut Context<Self>) {
        if !self.repositories_current(Serial(self.repositories.revision), cx) {
            return;
        }
        let Some(editor) = self
            .repositories
            .actions
            .as_ref()
            .and_then(|s| s.editor.as_ref())
        else {
            return;
        };
        if editor.name.entity_id() != id || &editor.value(cx) != script {
            return;
        }
        let mut saved = script.clone();
        saved.id = self.action_id(editor.previous.as_ref(), &saved.name, cx);
        let env = &self.spaces[self.active].environment;
        let result = env.update(cx, |env, cx| {
            if saved.id.is_none() {
                return Err("Choose a different action name for a unique shortcut.");
            }
            save_script(&mut env.actions, editor.previous.as_ref(), saved)?;
            env.automatic.retain(|a| env.actions.contains(a.script()));
            cx.notify();
            Ok(())
        });
        let Some(settings) = self.repositories.actions.as_mut() else {
            return;
        };
        match result {
            Ok(()) => *settings = Settings::default(),
            Err(why) => settings.error = Some(why),
        }
        cx.notify();
    }

    fn remove_action(&mut self, script: &Script, revision: Serial, cx: &mut Context<Self>) {
        if !self.repositories_current(revision, cx) {
            return;
        }
        let Some(settings) = self.repositories.actions.as_mut() else {
            return;
        };
        if settings.removing.as_ref() != Some(script) {
            settings.removing = Some(script.clone());
        } else {
            self.spaces[self.active].environment.update(cx, |env, cx| {
                env.actions.retain(|item| item != script);
                env.automatic.retain(|a| a.script() != script);
                cx.notify();
            });
            settings.removing = None;
        }
        cx.notify();
    }

    pub(super) fn action_settings(&self, settings: &Settings, cx: &Context<Self>) -> Div {
        let revision = Serial(self.repositories.revision);
        let mut view = column()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Project actions"))
            .child(hint("Imported actions stay manual until you approve them. Local actions override matching names in t3.json. Editing a command cancels its approval."));
        if let Some(error) = settings.error {
            view = view.child(hint(error).text_color(ui::DANGER));
        }
        if settings.saving {
            return view.child(hint("Saving approval…"));
        }
        if let Some(script) = &settings.approving {
            return view.child(self.action_approval(script, revision, cx));
        }
        if let Some(editor) = &settings.editor {
            return view.child(self.action_editor(editor, cx));
        }
        view = view.child(
            row()
                .child(
                    button("repo-actions-back", "‹ Repositories")
                        .small()
                        .quiet()
                        .acts_on(revision)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.repositories.actions = None;
                            cx.notify();
                        })),
                )
                .child(
                    button("repo-action-new", "New action…")
                        .small()
                        .acts_on(revision)
                        .on_click(cx.listener(|s, _, w, cx| s.edit_action(None, false, w, cx))),
                ),
        );
        let env = self.spaces[self.active].environment.read(cx);
        let local = &env.actions;
        let shared = self.repositories.listing.as_ref().map(|list| &list.project);
        let shared: &[Script] = match shared {
            Some(Ok(file)) => &file.scripts,
            Some(Err(reason)) => {
                view = view.child(hint(*reason).text_color(ui::DANGER));
                &[]
            }
            None => &[],
        };
        for (existing, items) in [(true, local.as_slice()), (false, shared)] {
            if items.is_empty() {
                continue;
            }
            view = view.child(hint(if existing {
                "Local actions"
            } else {
                "From t3.json"
            }));
            for (i, script) in items.iter().enumerate() {
                let (id, label) = if existing {
                    ("repo-action-edit", "Edit…")
                } else {
                    ("repo-action-import", "Import…")
                };
                let removing = settings.removing.as_ref() == Some(script);
                let authorized = env.automatic.iter().any(|a| a.script() == script);
                view = view.child(
                    row()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(visible(&script.name).into_owned()),
                        )
                        .when(existing, |line| {
                            let action = self.script_command(script);
                            let key = crate::shell::shortcuts::label(&action, cx);
                            let command = format!("script.{}.run", action.0);
                            let label = if key.is_empty() {
                                "Shortcut…".to_owned()
                            } else {
                                key
                            };
                            line.child(
                                button(("repo-action-key", i), label)
                                    .small()
                                    .quiet()
                                    .tip("Change the shortcut to review this action")
                                    .acts_on((revision, command))
                                    .on_click(cx.listener(
                                        |s, (rev, command): &(Serial, String), w, cx| {
                                            if s.repositories_current(*rev, cx) {
                                                s.open_panel(Panel::Shortcuts, w, cx);
                                                s.start_shortcut_edit(command, w, cx);
                                            }
                                        },
                                    )),
                            )
                        })
                        .when(existing && script.automatic(), |line| {
                            let (id, label) = if authorized {
                                ("repo-action-revoke", "Revoke")
                            } else {
                                ("repo-action-enable", "Enable…")
                            };
                            line.child(
                                button((id, i), label)
                                    .small()
                                    .acts_on((script.clone(), revision))
                                    .on_click(cx.listener(
                                        move |s, (script, rev): &(Script, Serial), _, cx| {
                                            if !s.repositories_current(*rev, cx) {
                                                return;
                                            }
                                            if authorized {
                                                s.save_approval(script, None, *rev, cx);
                                            } else if let Some(settings) =
                                                s.repositories.actions.as_mut()
                                            {
                                                settings.approving = Some(script.clone());
                                                settings.removing = None;
                                                settings.error = None;
                                                cx.notify();
                                            }
                                        },
                                    )),
                            )
                        })
                        .child(
                            button((id, i), label)
                                .small()
                                .acts_on((script.clone(), revision))
                                .on_click(cx.listener(
                                    move |s, (script, rev): &(Script, Serial), w, cx| {
                                        if s.repositories_current(*rev, cx) {
                                            s.edit_action(Some(script.clone()), existing, w, cx);
                                        }
                                    },
                                )),
                        )
                        .when(existing, |r| {
                            r.child(
                                button(
                                    (
                                        if removing {
                                            "repo-action-confirm"
                                        } else {
                                            "repo-action-delete"
                                        },
                                        i,
                                    ),
                                    if removing {
                                        "Confirm removal"
                                    } else {
                                        "Remove…"
                                    },
                                )
                                .small()
                                .when(removing, |b| b.danger())
                                .acts_on((script.clone(), revision))
                                .on_click(cx.listener(
                                    |s, (action, rev), _, cx| s.remove_action(action, *rev, cx),
                                )),
                            )
                        }),
                );
            }
        }
        view
    }

    fn action_editor(&self, editor: &Editor, cx: &Context<Self>) -> Div {
        let id = editor.name.entity_id();
        let mut icons = row();
        for (index, (label, icon)) in [
            ("Play", ScriptIcon::Play),
            ("Test", ScriptIcon::Test),
            ("Lint", ScriptIcon::Lint),
            ("Configure", ScriptIcon::Configure),
            ("Build", ScriptIcon::Build),
            ("Debug", ScriptIcon::Debug),
        ]
        .into_iter()
        .enumerate()
        {
            icons = icons.child(
                button(("repo-action-icon", index), label)
                    .small()
                    .quiet()
                    .selected(editor.template.icon == icon)
                    .acts_on((id, icon))
                    .on_click(cx.listener(|s, (id, icon), _, cx| {
                        if let Some(editor) = s
                            .repositories
                            .actions
                            .as_mut()
                            .and_then(|s| s.editor.as_mut())
                            && editor.name.entity_id() == *id
                        {
                            editor.template.icon = *icon;
                            cx.notify();
                        }
                    })),
            );
        }
        let mut triggers = row();
        for (name, label, selected) in [
            (
                "repo-action-setup",
                "On creation",
                editor.template.run_on_worktree_create,
            ),
            (
                "repo-action-wait",
                "Wait before first prompt",
                !editor.template.asynchronous,
            ),
            (
                "repo-action-stop",
                "Stop on settle",
                editor.template.stop_on_settle,
            ),
            (
                "repo-action-settle",
                "Run on settle",
                editor.template.run_on_settle,
            ),
        ] {
            if name == "repo-action-wait" && !editor.template.run_on_worktree_create {
                continue;
            }
            triggers = triggers.child(
                button(name, label)
                    .small()
                    .selected(selected)
                    .acts_on((id, if selected { "disable" } else { "enable" }))
                    .on_click(cx.listener(move |s, (id, _), _, cx| {
                        let Some(editor) = s
                            .repositories
                            .actions
                            .as_mut()
                            .and_then(|a| a.editor.as_mut())
                            .filter(|e| e.name.entity_id() == *id)
                        else {
                            return;
                        };
                        match name {
                            "repo-action-setup" => {
                                editor.template.run_on_worktree_create = !selected
                            }
                            "repo-action-wait" => editor.template.asynchronous = selected,
                            "repo-action-stop" => editor.template.stop_on_settle = !selected,
                            _ => editor.template.run_on_settle = !selected,
                        }
                        cx.notify();
                    })),
            );
        }
        column()
            .child(Input::new(&editor.name).aria_label("Action name"))
            .child(icons)
            .child(
                div()
                    .debug_selector(|| "repo-action-command".into())
                    .child(Textarea::new(&editor.command).aria_label("Shell command")),
            )
            .child(Input::new(&editor.preview).aria_label("Preview URL"))
            .child(triggers)
            .child(
                row()
                    .child(
                        button("repo-action-cancel", "Cancel")
                            .small()
                            .quiet()
                            .acts_on(id)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.repositories.actions = Some(Settings::default());
                                cx.notify();
                            })),
                    )
                    .child(
                        button("repo-action-save", "Save local action")
                            .small()
                            .main()
                            .acts_on((id, editor.value(cx)))
                            .on_click(
                                cx.listener(|s, (id, script), _, cx| {
                                    s.save_action(*id, script, cx)
                                }),
                            ),
                    ),
            )
    }
}

impl Shell {
    fn action_approval(&self, script: &Script, revision: Serial, cx: &Context<Self>) -> Div {
        let project = &self.spaces[self.active].project.root;
        let mut view = column()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(visible(&script.name).into_owned()))
            .child(hint(format!("Project · {}", super::view::path_label(project))))
            .child(hint("This command runs with your account and saved environment variables. Only enable it if you trust the project and the code it checks out."))
            .child(div().bg(ui::SUNKEN).p(px(10.)).rounded(px(6.)).whitespace_normal()
                .font_family(ui::code(cx)).child(visible(&script.command).into_owned()));
        if script.run_on_worktree_create {
            view = view.child(hint(if script.asynchronous {
                "Run in the background when you create a worktree from this window."
            } else {
                "Finish setup before the first prompt. A failure keeps your worktree and stops the send."
            }));
        }
        if script.run_on_settle {
            view = view.child(hint(
                "Run when you settle this thread, only in its own worktree.",
            ));
        }
        if script.stop_on_settle {
            view = view.child(hint("Stop this action and its child processes on settle."));
        }
        view.child(
            row()
                .child(
                    button("repo-action-cancel-approval", "Cancel")
                        .small()
                        .quiet()
                        .acts_on(revision)
                        .on_click(cx.listener(|s, rev, _, cx| {
                            if s.repositories_current(*rev, cx) {
                                s.repositories.actions = Some(Settings::default());
                                cx.notify();
                            }
                        })),
                )
                .child(
                    button("repo-action-allow", "Allow automatic runs")
                        .small()
                        .main()
                        .acts_on((script.clone(), revision))
                        .on_click(cx.listener(|s, (script, rev): &(Script, Serial), _, cx| {
                            s.approve_action(script.clone(), *rev, cx);
                        })),
                ),
        )
    }

    fn approve_action(&mut self, script: Script, revision: Serial, cx: &mut Context<Self>) {
        if !self.repositories_current(revision, cx) {
            return;
        }
        let Some(settings) = self.repositories.actions.as_mut() else {
            return;
        };
        if settings.saving || settings.approving.as_ref() != Some(&script) {
            return;
        }
        let project = self.spaces[self.active].project.root.clone();
        settings.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (script, grant) = cx
                .background_spawn(async move {
                    let approval = Approval::new(&project, &script);
                    (script, approval)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !s.repositories_current(revision, cx) {
                    return;
                }
                let Some(settings) = &mut s.repositories.actions else {
                    return;
                };
                if settings.approving.as_ref() != Some(&script) {
                    return;
                }
                settings.saving = false;
                match grant {
                    Ok(grant) => s.save_approval(&script, Some(grant), revision, cx),
                    Err(why) => {
                        settings.error = Some(why);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn save_approval(
        &mut self,
        script: &Script,
        grant: Option<Approval>,
        revision: Serial,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = &mut self.repositories.actions else {
            return;
        };
        let space = &mut self.spaces[self.active];
        if settings.saving || !space.environment.read(cx).actions.contains(script) {
            return;
        }
        let Some(store) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
            .filter(|store| {
                self.welcome.is_none()
                    && !self.unread.holds_the_only_copy()
                    && !space.project.root.starts_with(store)
                    && !store.starts_with(&space.project.root)
            })
        else {
            settings.error = Some("A separate, writable Globe profile is required.");
            cx.notify();
            return;
        };
        let project = space.project.root.clone();
        let allow = grant.is_some();
        let script = script.clone();
        space.project.profile.environment = space.environment.update(cx, |env, cx| {
            env.automatic.retain(|old| old.script().name != script.name);
            env.automatic.extend(grant);
            cx.notify();
            env.clone()
        });
        settings.saving = true;
        settings.approving = None;
        self.save();
        let flush = self.saver.flushed();
        cx.notify();
        cx.spawn(async move |this, cx| {
            flush.await;
            let verified = cx.background_spawn(async move {
                Approval::saved(&store, &project, &script) == Some(allow)
            }).await;
            let _ = this.update(cx, |s, cx| {
                if !s.repositories_current(revision, cx) { return; }
                if let Some(settings) = &mut s.repositories.actions {
                    settings.saving = false;
                    settings.error = (!verified).then_some("Couldn’t verify the saved approval. Check profile access before starting another worktree.");
                    cx.notify();
                }
            });
        }).detach();
    }
}
