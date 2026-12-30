use super::*;

impl Shell {
    pub(in crate::shell) fn generation_page(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.generation;
        let busy = state.pending.is_some();
        let intro = "Use a signed-in CLI, an API account or a local endpoint. Saving a new generator leaves it off and sends nothing.";
        let mut body = column()
            .gap(px(14.))
            .child(hint(intro))
            .when_some(state.error, |d, msg| {
                d.child(
                    hint(msg)
                        .text_color(ui::DANGER)
                        .debug_selector(|| "generation-error".into()),
                )
            })
            .when_some(state.notice, |d, msg| {
                d.child(hint(msg).text_color(ui::GOOD))
            })
            .when(busy, |d| d.child(hint("Working…")));
        if let Some(editor) = &state.editor {
            return body.child(editor.view(busy, cx));
        }
        body = body.child(
            row()
                .child(
                    button("generation-add", "Add generator")
                        .main()
                        .small()
                        .when(busy || !state.loaded, |b| b.off("Load settings first."))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, w, cx| s.edit_generator(None, w, cx))),
                )
                .child(
                    button("generation-reload", "Reload")
                        .small()
                        .when(busy, |b| b.off("Wait for the current request."))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, _, cx| s.sync_generators(None, cx))),
                ),
        );
        if state.config.generators.is_empty() {
            return body.child(hint("Globe names local threads from their first words until you enable automatic titles."));
        }
        body = body.child(hint("Automatic titles send the first message of new local chats to your chosen generator. Git suggestions send your draft or thread title for branch names, or staged changes for commit messages, only when you ask. These requests may cost money."));
        for (i, (name, generator)) in state.config.generators.iter().enumerate() {
            let titles = state.config.titles.as_ref() == Some(name);
            let git = state.config.git.as_ref() == Some(name);
            let toggle = |title: bool, enabled: bool, label: &'static str, id: &str| {
                let selected = name.clone();
                button(format!("generation-{id}-{i}"), label)
                    .small()
                    .selected(enabled)
                    .when(busy, |b| b.off("Wait for settings to save."))
                    .acts_on((
                        (name.clone(), generator.address().to_owned()),
                        (generator.model.clone(), label),
                    ))
                    .on_click(
                        cx.listener(move |s, _, _, cx| s.choose_generator(&selected, title, cx)),
                    )
            };
            let controls = if state.remove.as_ref() == Some(name) {
                row()
                    .child("Remove this generator and turn off its settings?")
                    .child(
                        button("generation-confirm-remove", "Remove")
                            .danger()
                            .small()
                            .acts_on(name.clone())
                            .on_click(cx.listener(|s, name: &String, _, cx| {
                                let mut next = s.generation.config.clone();
                                next.remove(name);
                                s.sync_generators(Some(next), cx);
                            })),
                    )
                    .child(
                        button("generation-cancel-remove", "Cancel")
                            .small()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.generation.remove = None;
                                cx.notify();
                            })),
                    )
            } else {
                row()
                    .child(toggle(
                        true,
                        titles,
                        if titles {
                            "Turn off titles"
                        } else {
                            "Enable automatic titles"
                        },
                        "titles",
                    ))
                    .child(toggle(
                        false,
                        git,
                        if git {
                            "Turn off Git suggestions"
                        } else {
                            "Use for Git suggestions"
                        },
                        "git",
                    ))
                    .child(
                        button(format!("generation-edit-{i}"), "Edit")
                            .small()
                            .when(busy, |b| b.off("Wait for settings to save."))
                            .acts_on(name.clone())
                            .on_click(cx.listener(|s, name: &String, w, cx| {
                                s.edit_generator(Some(name.clone()), w, cx)
                            })),
                    )
                    .child(
                        button(format!("generation-remove-{i}"), "Remove…")
                            .quiet()
                            .small()
                            .when(busy, |b| b.off("Wait for settings to save."))
                            .acts_on(name.clone())
                            .on_click(cx.listener(|s, name: &String, _, cx| {
                                s.generation.remove = Some(name.clone());
                                cx.notify();
                            })),
                    )
            };
            body = body.child(
                column()
                    .border_t_1()
                    .border_color(ui::BORDER)
                    .pt(px(14.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                    .child(hint(format!(
                        "{} · {}",
                        generator.provider.name(),
                        generator.model
                    )))
                    .child(hint(format!("Sends requests to {}", generator.address())))
                    .child(controls),
            );
        }
        body
    }
}

impl Editor {
    fn view(&self, busy: bool, cx: &Context<Shell>) -> Div {
        let field = |name: &'static str, input: &Entity<InputState>| {
            column()
                .gap(px(5.))
                .child(name)
                .child(Input::new(input).aria_label(name).w_full().disabled(busy))
        };
        let providers = row().children(
            [
                (Provider::ClaudeCode, "claude-code"),
                (Provider::Codex, "codex"),
                (Provider::OpenAi, "openai"),
                (Provider::Anthropic, "anthropic"),
                (Provider::OpenRouter, "openrouter"),
                (Provider::Custom, "custom"),
            ]
            .into_iter()
            .map(|(provider, id)| {
                button(format!("generation-{id}"), provider.name())
                    .small()
                    .selected(self.provider == provider)
                    .when(busy, |b| b.off("Wait for this request."))
                    .acts_on(id)
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_provider(provider, w, cx)))
            }),
        );
        let current = self.value(cx);
        let check = |models: bool, title: &'static str, id: &'static str| {
            button(id, title)
                .small()
                .when(busy, |b| b.off("Wait for this request."))
                .acts_on((
                    (id, current.address().to_owned()),
                    (current.model.clone(), current.key_env.clone()),
                ))
                .on_click(cx.listener(move |s, _, _, cx| s.check_generator(models, cx)))
        };
        let query = current.model.to_ascii_lowercase();
        let matches: Vec<_> = self
            .choices
            .iter()
            .filter(|id| id.to_ascii_lowercase().contains(&query))
            .take(12)
            .collect();
        let custom = self.provider == Provider::Custom;
        let choice = match self.provider {
            Provider::ClaudeCode => {
                "Uses your Claude Code sign-in in safe mode with tools disabled. Test sends a short sample through Claude Code and uses your plan."
            }
            Provider::Codex => {
                "Uses OpenAI via your Codex sign-in. The CLI runs read-only and ignores custom providers from config.toml. Test sends a short sample and uses your plan."
            }
            _ => "",
        };
        let mut form = column()
            .child(providers)
            .child(field("Name", &self.name))
            .when(custom, |d| {
                d.child(field("OpenAI-compatible API base URL", &self.url))
            });
        if self.provider.account().is_some() {
            form = form.child(hint(choice)).child(hint(
                "Show models uses the local model list. Install or sign in under Accounts.",
            ));
        } else {
            let label = if custom {
                "API key variable, optional"
            } else {
                "API key variable"
            };
            form = form.child(field(label, &self.key)).child(hint(
                "Enter an environment variable name only. Keep the key in your login environment.",
            ));
        }
        form = form.child(field("Model ID", &self.model));
        if !self.choices.is_empty() {
            let buttons = matches.into_iter().enumerate().map(|(i, id)| {
                button(format!("generation-model-{i}"), id.clone())
                    .small()
                    .when(busy, |b| b.off("Wait for this request."))
                    .acts_on(id.clone())
                    .on_click(cx.listener(|s, id: &String, w, cx| {
                        if let Some(editor) = &s.generation.editor {
                            editor
                                .model
                                .update(cx, |field, cx| field.set_value(id.clone(), w, cx));
                        }
                        cx.notify();
                    }))
            });
            form = form
                .child(hint(format!(
                    "{} models found. Type part of an ID to narrow the list.",
                    self.choices.len()
                )))
                .child(row().children(buttons));
        }
        if self.provider.account().is_none() {
            let destination = if current.address().is_empty() {
                "the entered API base URL"
            } else {
                current.address()
            };
            form=form.child(hint(format!("Show models looks up the catalog. Test sends a short sample and may cost money. Both send any configured key to {destination}.")));
        }
        let actions = row()
            .pt(px(6.))
            .child(
                button("generation-save", "Save")
                    .small()
                    .main()
                    .when(busy, |b| b.off("Wait for this request."))
                    .acts_on((
                        (self.name.entity_id(), current.model.clone()),
                        (current.key_env.clone(), current.base_url.clone()),
                    ))
                    .on_click(cx.listener(|s, _, _, cx| s.save_generator(cx))),
            )
            .child(
                button("generation-cancel", "Cancel")
                    .small()
                    .when(busy, |b| b.off("Wait for this request."))
                    .acts_on(Fixed)
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.generation.editor = None;
                        s.generation.error = None;
                        s.generation.notice = None;
                        w.focus(&s.focus, cx);
                        cx.notify();
                    })),
            );
        form = form.child(
            row()
                .child(check(true, "Show models", "generation-models"))
                .child(check(false, "Test", "generation-test")),
        );
        if self.original.is_some() {
            form=form.child(hint("Changing this generator turns off its title and Git settings until you enable them again."));
        }
        form.child(actions)
    }
}
