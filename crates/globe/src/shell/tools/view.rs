use super::*;

impl Shell {
    pub(in crate::shell) fn tools_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.tools;
        let busy = state.pending.is_some();
        let scope = |id: String, name: String, project: Option<String>| {
            button(id, name)
                .small()
                .selected(state.scope == project)
                .when(
                    busy || state.editor.is_some() || state.sign_in.is_some(),
                    |b| b.off("Finish editing before changing projects."),
                )
                .acts_on(project)
                .on_click(cx.listener(|s, scope: &Option<String>, w, cx| {
                    s.tools_scope(scope.clone(), w, cx)
                }))
        };
        let mut body = column()
            .gap(px(14.))
            .child(
                row()
                    .child(scope("tools-all".into(), "All projects".into(), None))
                    .children(self.spaces.iter().enumerate().map(|(i, space)| {
                        scope(
                            format!("tools-project-{i}"),
                            space.project.name(),
                            Some(space_id(&space.project.root)),
                        )
                    })),
            )
            .when_some(state.error.as_ref(), |d, error| {
                d.child(
                    hint(error.clone())
                        .text_color(ui::DANGER)
                        .debug_selector(|| "tools-error".into()),
                )
            });
        if let Some(sign_in) = &state.sign_in {
            return body.child(self.sign_in_view(sign_in, cx));
        }
        if let Some(editor) = &state.editor {
            return body.child(editor.view(busy, cx));
        }
        body = body.child(
            row()
                .child(title("MCP servers"))
                .child(div().flex_1())
                .child(self.discover_button(cx))
                .child(
                    button("tools-reload", if busy { "Checking…" } else { "Reload" })
                        .small()
                        .when(busy, |b| b.off("Checking tools…"))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, w, cx| s.open_tools(w, cx))),
                )
                .child(
                    button("tools-add", "Add server")
                        .main()
                        .small()
                        .when(busy || !state.loaded, |b| {
                            b.off("Wait for your profile to load.")
                        })
                        .acts_on(Serial(state.revision))
                        .on_click(cx.listener(|s, _, w, cx| s.edit_tool(Edit::New, w, cx))),
                ),
        );
        if !state.loaded {
            return body;
        }
        let effective = state.config.effective(state.scope.as_deref());
        if let Some(search) = &state.discovered {
            body = body.child(self.review_servers(search, cx));
        }
        body.child(hint("Globe sends servers to Claude Code and Codex outside Supervised and Plan modes. Only add servers you trust. Commands run as your user and remote tools can change data."))
        .child(hint(if state.scope.is_some() {
            "This project inherits your servers. Switch one off here, edit it for this project or reset it to use the shared settings."
        } else {
            "Select a project to sign in to an HTTP server or share servers with an ACP agent."
        }))
        .when_some(state.scope.as_ref(), |d, project| {
            let allowed = effective.allow_acp_servers;
            d.child(row()
                .child(hint("ACP agents control their own permissions.").flex_1())
                .child(button("tools-allow-acp", if allowed { "Stop sharing with ACP" } else { "Allow servers for ACP" })
                    .small().selected(allowed)
                    .when(busy, |b| b.off("Saving…"))
                    .acts_on((project.clone(),Serial(state.revision)))
                    .on_click(cx.listener(move |s, (id,_): &(String, Serial), w,cx| {
                        let mut config=s.tools.config.clone();
                        config.allow_acp(id,!allowed);
                        s.load_tools(Some(config),w,cx);
                    }))))
        })
        .when(effective.servers.is_empty(), |d|d.child(column().bg(ui::RAISED).rounded(px(10.)).p(px(14.))
            .child("No MCP servers added")
            .child(hint("Globe leaves each agent’s own configuration alone."))))
        .children(effective.servers.iter().map(|(name,server)| self.tool_row(name,server,cx)))
        .child(self.skill_list(&effective,cx))
    }

    fn tool_row(&self, name: &str, server: &Server, cx: &Context<Self>) -> Div {
        let state = &self.tools;
        let project = state
            .scope
            .as_deref()
            .and_then(|id| state.config.project_settings_overrides.get(id));
        let custom = project.is_some_and(|p| p.mcp_servers.contains_key(name));
        let shared = state.config.mcp_servers.contains_key(name);
        let reset = custom && shared;
        let busy = state.pending.is_some();
        let label = match &server.transport {
            Transport::Stdio { command, .. } => format!("Command · {command}"),
            Transport::Http { url, .. } => format!("HTTP · {url}"),
            Transport::OAuth { url, .. } => format!("OAuth · {url}"),
            Transport::Inherit {} => String::new(),
        };
        let enabled = server.enabled;
        let key = (name.to_owned(), Serial(state.revision));
        let remove = |id: String, label: &'static str| {
            button(id, label)
                .small()
                .quiet()
                .when(busy, |b| b.off("Saving…"))
                .acts_on(key.clone())
                .on_click(cx.listener(|s, (name, _): &(String, Serial), w, cx| {
                    let mut config = s.tools.config.clone();
                    config.remove(s.tools.scope.as_deref(), name);
                    s.load_tools(Some(config), w, cx);
                }))
        };
        let actions = if state.remove.as_deref() == Some(name) {
            row()
                .child(hint("Remove this server?"))
                .child(
                    button(format!("tools-keep-{name}"), "Keep")
                        .small()
                        .acts_on(key.clone())
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.tools.remove = None;
                            cx.notify();
                        })),
                )
                .child(remove(format!("tools-confirm-{name}"), "Remove"))
        } else {
            row()
                .child(
                    button(
                        format!("tools-switch-{name}"),
                        if enabled { "Disable" } else { "Enable" },
                    )
                    .small()
                    .name(format!(
                        "{} {name}",
                        if enabled { "Disable" } else { "Enable" }
                    ))
                    .when(busy, |b| b.off("Saving…"))
                    .acts_on(key.clone())
                    .on_click(cx.listener(
                        move |s, (name, _): &(String, Serial), w, cx| {
                            let mut config = s.tools.config.clone();
                            config.enable(s.tools.scope.as_deref(), name, !enabled);
                            s.load_tools(Some(config), w, cx);
                        },
                    )),
                )
                .children(self.oauth_action(name, server, cx))
                .when(!matches!(server.transport, Transport::OAuth { .. }), |d| {
                    d.child(
                        button(format!("tools-edit-{name}"), "Edit")
                            .small()
                            .when(busy, |b| b.off("Saving…"))
                            .acts_on(key.clone())
                            .on_click(cx.listener(|s, (name, _): &(String, Serial), w, cx| {
                                s.edit_tool(Edit::Existing(name.clone()), w, cx);
                            })),
                    )
                })
                .when(reset, |d| {
                    d.child(remove(format!("tools-reset-{name}"), "Reset"))
                })
                .when(state.scope.is_none() || (custom && !shared), |d| {
                    d.child(
                        button(format!("tools-remove-{name}"), "Remove")
                            .small()
                            .quiet()
                            .when(busy, |b| b.off("Saving…"))
                            .acts_on(key.clone())
                            .on_click(cx.listener(|s, (name, _): &(String, Serial), _, cx| {
                                s.tools.remove = Some(name.clone());
                                cx.notify();
                            })),
                    )
                })
        };
        column()
            .border_b_1()
            .border_color(ui::BORDER)
            .pb(px(12.))
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(134.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(name.to_owned()),
                            )
                            .child(hint(label).truncate()),
                    )
                    .child(actions),
            )
            .when(!enabled, |d| d.child(hint("Disabled")))
            .when_some(state.issues.get(name), |d, issue| {
                d.child(hint(issue.clone()).text_color(ui::WARNING))
            })
    }

    fn skill_list(&self, effective: &Effective, cx: &Context<Self>) -> Div {
        let state = &self.tools;
        let busy = state.pending.is_some();
        let mut names = state.config.disabled_skills.clone();
        if let Some(project) = state
            .scope
            .as_deref()
            .and_then(|id| state.config.project_settings_overrides.get(id))
        {
            names.extend(project.disabled_skills.keys().cloned());
        }
        for group in cx.global::<Catalog>().groups() {
            names.extend(
                group
                    .commands
                    .iter()
                    .filter(|command| !command.builtin)
                    .map(|command| command.name.clone()),
            );
        }
        let filter = state
            .skill
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        let rows = names
            .into_iter()
            .filter(|name| {
                let lower = name.to_lowercase();
                lower.contains(&filter) && seen.insert(lower)
            })
            .take(40)
            .map(|name| {
                let hidden = effective
                    .disabled_skills
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&name));
                row()
                    .child(div().flex_1().truncate().child(name.clone()))
                    .child(hint(if hidden { "Hidden" } else { "Visible" }))
                    .child(
                        button(
                            format!("tools-skill-{name}"),
                            if hidden { "Show" } else { "Hide" },
                        )
                        .small()
                        .when(busy, |b| b.off("Saving…"))
                        .acts_on((name, Serial(state.revision)))
                        .on_click(cx.listener(
                            move |s, (name, _): &(String, Serial), w, cx| {
                                s.hide_skill(name, !hidden, w, cx)
                            },
                        )),
                    )
            });
        column().mt(px(6.)).child(title("Skills"))
            .child(hint("Hide skills from Claude Code and Codex by name. Changes apply on the next session. ACP agents manage their own skills."))
            .when_some(state.skill.as_ref(), |d,input|d.child(row()
                .child(div().flex_1().min_w_0().child(Input::new(input).aria_label("Skill name").w_full().disabled(busy)))
                .child(button("tools-hide","Hide skill").small()
                    .when(busy || filter.is_empty(), |b| b.off("Enter an exact skill name."))
                    .acts_on((input.entity_id(),filter.clone()))
                    .on_click(cx.listener(|s,_,w,cx| s.hide_named_skill(w,cx))))))
            .children(rows)
    }
}

fn title(label: &'static str) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(15.))
        .child(label)
}
