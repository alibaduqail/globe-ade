use super::super::view::{column, note, row, title};
use super::*;
use crate::press::{Fixed, Serial};
use gpui_component::input::Input;

impl Shell {
    pub(in crate::shell::secrets) fn providers_view(&self, cx: &Context<Self>) -> Div {
        let state = &self.secrets.providers;
        let busy = state.pending.is_some();
        let serial = Serial(state.revision);
        let mut content =
            column()
                .child(title("1Password"))
                .when_some(state.error.as_ref(), |d, error| {
                    d.child(
                        note(error.clone())
                            .text_color(ui::DANGER)
                            .debug_selector(|| "secrets-error".into()),
                    )
                });
        if let Some(edit) = &state.edit {
            let verifying = state.checking.is_some();
            let save = button("secrets-save", "Save")
                .main()
                .when(busy || verifying, |b| b.off("Wait for 1Password."))
                .acts_on(serial)
                .on_click(cx.listener(|s, _, _, cx| s.save_secret_provider(cx)));
            let cancel = button("secrets-cancel", "Cancel")
                .quiet()
                .when(busy, |b| b.off("Saving…"))
                .acts_on(serial)
                .on_click(cx.listener(|s, _, w, cx| {
                    s.secrets.cancel_provider_edit();
                    w.focus(&s.focus, cx);
                    cx.notify();
                }));
            return match edit {
                Edit::Provider {
                    original,
                    name,
                    account,
                } => {
                    let heading = if original.is_some() {
                        "Edit provider"
                    } else {
                        "Add provider"
                    };
                    content
                        .child(title(heading))
                        .when(original.is_some(), |d| {
                            d.child(note("Changing this account affects all linked keys in every project."))
                        })
                        .child(note(
                            "Enter a 1Password account shorthand, sign-in address or ID. Keep passwords and tokens out of these fields.",
                        ))
                        .child(note("Provider name"))
                        .child(Input::new(name).aria_label("Provider name").w_full())
                        .child(note("1Password account"))
                        .child(Input::new(account).aria_label("1Password account").mask_toggle().w_full())
                        .child(row().child(save).child(cancel))
                }
                Edit::Remove(name) => {
                    let confirm = button("secrets-confirm-remove", "Remove provider")
                        .danger()
                        .when(busy, |b| b.off("Saving…"))
                        .acts_on((name.clone(), serial))
                        .on_click(cx.listener(|s, _, _, cx| s.save_secret_provider(cx)));
                    content
                        .child(title(format!("Remove {name}?")))
                        .child(note(
                            "This clears the provider’s references in all projects. Existing sessions keep their keys. Your 1Password vault stays unchanged.",
                        ))
                        .child(row().child(confirm).child(cancel))
                }
                Edit::Bind {
                    label,
                    agent,
                    provider,
                    reference,
                    verified,
                    ..
                } => {
                    let choose = |(index, name): (usize, &String)| {
                        button(format!("secrets-choice-{index}"), name.clone())
                            .small()
                            .selected(provider == name)
                            .when(busy || verifying, |b| b.off("Wait for 1Password."))
                            .acts_on((name.clone(), serial))
                            .on_click(cx.listener(|s, (name, _): &(String, Serial), _, cx| {
                                let state = &mut s.secrets.providers;
                                if let Some(Edit::Bind {
                                    provider, verified, ..
                                }) = &mut state.edit
                                {
                                    *provider = name.clone();
                                    *verified = false;
                                    state.error = None;
                                    cx.notify();
                                }
                            }))
                    };
                    let choices = state
                        .config
                        .iter()
                        .flat_map(|c| c.providers().keys())
                        .enumerate()
                        .map(choose);
                    let check = button(
                        "secrets-verify",
                        if verifying {
                            "Checking…"
                        } else {
                            "Check reference"
                        },
                    )
                    .when(busy || verifying, |b| b.off("Wait for 1Password."))
                    .acts_on(reference.entity_id())
                    .on_click(cx.listener(|s, _, _, cx| s.verify_secret_provider(cx)));
                    content
                        .child(title(format!("{label} · {}", agent.variable())))
                        .child(note(
                            "Choose a provider and paste a reference. Globe reads it when the installed agent starts. The agent and its child processes can read this key.",
                        ))
                        .child(row().flex_wrap().children(choices))
                        .child(Input::new(reference).aria_label("1Password reference").mask_toggle().w_full())
                        .when(*verified, |d| {
                            d.child(note("This field can be passed to the agent.").text_color(ui::GOOD))
                        })
                        .child(row().flex_wrap().child(check).child(save).child(cancel))
                }
            };
        }
        let add = button("secrets-add", "Add provider")
            .small()
            .main()
            .when(busy || state.config.is_none(), |b| {
                b.off("Load this profile first.")
            })
            .acts_on(serial)
            .on_click(cx.listener(|s, _, w, cx| s.edit_secret_provider(None, w, cx)));
        let reload = button("secrets-reload", if busy { "Loading…" } else { "Reload" })
            .small()
            .when(busy, |b| b.off("Loading…"))
            .acts_on(Fixed)
            .on_click(cx.listener(|s, _, _, cx| s.open_secret_providers(cx)));
        content = content
            .child(note(
                "Install the 1Password CLI on this computer. Globe saves only account names and references. Checking a field reads it once without showing its value.",
            ))
            .child(row().child(add).child(reload));
        let Some(profile) = &state.config else {
            return content;
        };
        if profile.providers().is_empty() {
            return content;
        }
        for (index, name) in profile.providers().keys().enumerate() {
            let linked = profile.uses(name);
            content = content.child(
                row()
                    .child(
                        column()
                            .gap(px(2.))
                            .flex_1()
                            .child(title(name.clone()))
                            .child(note(if linked == 1 {
                                "1 linked key".to_owned()
                            } else {
                                format!("{linked} linked keys")
                            })),
                    )
                    .child(
                        button(format!("secrets-edit-{index}"), "Edit")
                            .small()
                            .when(busy, |b| b.off("Saving…"))
                            .acts_on((name.clone(), serial))
                            .on_click(cx.listener(|s, (name, _): &(String, Serial), w, cx| {
                                s.edit_secret_provider(Some(name.clone()), w, cx);
                            })),
                    )
                    .child(
                        button(format!("secrets-remove-{index}"), "Remove")
                            .quiet()
                            .small()
                            .when(busy, |b| b.off("Saving…"))
                            .acts_on((name.clone(), serial))
                            .on_click(cx.listener(|s, (name, _): &(String, Serial), _, cx| {
                                s.secrets.providers.edit = Some(Edit::Remove(name.clone()));
                                s.secrets.providers.error = None;
                                s.page_scroll.set_offset(Point::default());
                                cx.notify();
                            })),
                    ),
            );
        }
        let Some(space) = self.spaces.get(self.active) else {
            return content;
        };
        let project = space_id(&space.project.root);
        content = content
            .child(title(format!("Agent keys · {}",space.project.name())))
            .child(note(
                "New sessions use these keys in this project. Custom backends and ACP commands use their own sign-in.",
            ));
        for (agent, label) in [(Agent::Claude, "Claude Code"), (Agent::Codex, "Codex")] {
            let saved = profile.binding(&project, agent);
            let denied = policy::current().driver(agent.driver()).is_err();
            if saved.is_none() && denied {
                continue;
            }
            let variable = agent.variable();
            let field = saved.map_or("Use agent sign-in", |b| b.provider.as_str());
            content = content.child(
                row()
                    .child(
                        column()
                            .gap(px(2.))
                            .flex_1()
                            .child(title(label))
                            .child(note(format!("{variable} · {field}"))),
                    )
                    .when(!denied, |d| {
                        d.child(
                            button(
                                format!("secrets-bind-{variable}"),
                                if saved.is_some() {
                                    "Edit"
                                } else {
                                    "Use 1Password"
                                },
                            )
                            .small()
                            .when(busy, |b| b.off("Saving…"))
                            .acts_on(((project.clone(), variable), serial))
                            .on_click(cx.listener(
                                move |s, ((id, _), _): &((String, &'static str), Serial), w, cx| {
                                    s.bind_secret_provider(id, agent, w, cx)
                                },
                            )),
                        )
                    })
                    .when(saved.is_some(), |d| {
                        d.child(
                            button(format!("secrets-clear-{variable}"), "Clear")
                                .quiet()
                                .small()
                                .when(busy, |b| b.off("Saving…"))
                                .acts_on(((project.clone(), variable), serial))
                                .on_click(cx.listener(
                                    move |s,
                                          ((id, _), _): &((String, &'static str), Serial),
                                          _,
                                          cx| {
                                        if let Some(mut profile) =
                                            s.secrets.providers.config.clone()
                                        {
                                            profile.clear(id, agent);
                                            s.load_secret_providers(Some(profile), cx);
                                        }
                                    },
                                )),
                        )
                    }),
            );
        }
        content
    }
}
