use super::*;
use gpui_component::{FocusTrapElement as _, input::Input};

pub(super) fn row() -> Div {
    div().flex().items_center().gap(px(8.)).min_w_0()
}

pub(super) fn column() -> Div {
    div().flex().flex_col().gap(px(10.)).min_w_0()
}

pub(super) fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(ui::MUTED)
        .child(text.into())
}

pub(super) fn title(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::STRONG)
        .child(text.into())
}

impl Shell {
    pub(in crate::shell) fn secrets_view(
        &mut self,
        root: Div,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if !self.secrets.swept {
            self.secrets.swept = true;
            if !cx.background_executor().is_test()
                && let Some(folder) = self
                    .preferences
                    .as_deref()
                    .and_then(Path::parent)
                    .map(Path::to_owned)
            {
                cx.background_spawn(async move { cleanup(&folder) })
                    .detach();
            }
        }
        if self.secrets.pending.is_none() && self.secrets.grants.is_empty() {
            return root;
        }
        self.refresh_secrets(cx);
        let Some(p) = &self.secrets.pending else {
            return root;
        };
        let covered = self.welcome.is_some()
            || self.server_view().is_some()
            || self.panel.is_some()
            || self.overlaid()
            || self.question.is_some()
            || self.profile.is_some()
            || self.new_project.is_some()
            || self.importing.is_some();
        if !matches!(p.stage, Stage::Offered)
            && (covered || !self.active_secret_thread(&p.scope, cx))
        {
            self.end_secret(&p.id.clone(), "cancelled", cx);
            return root;
        }
        if covered {
            return root;
        }
        if matches!(p.stage, Stage::Offered) {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().relative().flex_1().min_h_0().child(root))
                .child(
                    row()
                        .flex_shrink_0()
                        .bg(ui::FLOATING)
                        .px(px(16.))
                        .py(px(10.))
                        .border_t_1()
                        .border_color(ui::BORDER)
                        .child(
                            column()
                                .gap(px(2.))
                                .flex_1()
                                .child(
                                    title(format!("Private request · Closes at {}", p.closes_at))
                                        .text_size(px(14.))
                                        .truncate(),
                                )
                                .child(note(p.origin.clone()).truncate()),
                        )
                        .child(decline(&p.id, cx))
                        .child(
                            button("secret-review", "Review")
                                .main()
                                .acts_on(p.id.clone())
                                .on_click(
                                    cx.listener(|s, id: &String, w, cx| s.review_secret(id, w, cx)),
                                ),
                        ),
                );
        }
        let id = p.id.clone();
        let mut card = column()
            .id("private-request")
            .w(px(540.))
            .max_w(relative(0.94))
            .max_h(relative(0.94))
            .overflow_y_scroll()
            .role(Role::Dialog)
            .aria_label("Private request")
            .rounded(px(16.))
            .bg(ui::RAISED)
            .p(px(22.))
            .border_1()
            .border_color(ui::BORDER)
            .text_size(px(14.))
            .line_height(px(20.))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(title("Private request").text_size(px(18.)))
                    .child(note(format!("Closes at {}", p.closes_at))),
            )
            .child(note(format!("Local project · {}", p.origin)).text_color(ui::TEXT))
            .child(note(format!("Thread {}", p.scope.thread)))
            .child(
                column()
                    .p(px(12.))
                    .gap(px(4.))
                    .rounded(px(9.))
                    .bg(ui::CARD)
                    .child(note("The agent asks for"))
                    .child(title(p.request.label.clone()))
                    .child(div().child(p.request.reason.clone()))
                    .when_some(p.request.page_origin(), |d, origin| {
                        d.child(note(format!("Suggested site · {origin}")))
                    }),
            );
        match &p.stage {
            Stage::Editing(form) => {
                let file = p.request.delivery() == Delivery::File;
                card = card.child(if file {
                    note("The agent’s commands and other programs running as you can read these files. They can copy or print the values. Globe removes the files after 10 minutes or when this run ends, whichever comes first.").text_color(ui::WARNING)
                } else {
                    note("Only Android wireless pairing can use this six-digit code. You’ll confirm the destination separately. The code expires after one use, 10 minutes or the end of this run.")
                });
                card = card.children(form.fields.iter().enumerate().map(|(i, entry)| {
                    p.field(i, entry, self.secrets.providers.config.as_ref(), cx)
                }));
                if file {
                    card = card.child(
                        row()
                            .child(
                                ui::switch(
                                    "secret-file-access",
                                    "Allow file access",
                                    form.allow_files,
                                )
                                .acts_on(p.id.clone())
                                .on_click(cx.listener(
                                    |s, id: &String, _, cx| {
                                        if let Some(Pending {
                                            stage: Stage::Editing(form),
                                            ..
                                        }) = s.secrets.pending.as_mut().filter(|p| p.id == *id)
                                        {
                                            form.allow_files = !form.allow_files;
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .child("Allow agent commands to read the temporary files"),
                            ),
                    );
                }
                let save = button(
                    "secret-save",
                    if file {
                        "Save private files"
                    } else {
                        "Save pairing code"
                    },
                )
                .main()
                .when_some(form.blocked(&p.request, cx), |b, reason| b.off(reason))
                .acts_on(p.id.clone())
                .on_click(cx.listener(|s, id: &String, w, cx| s.save_secret(id, w, cx)));
                card = card
                    .when_some(form.error.as_ref(), |d, e| {
                        d.child(note(e.clone()).text_color(ui::DANGER))
                    })
                    .child(
                        row()
                            .flex_wrap()
                            .justify_end()
                            .mt(px(6.))
                            .child(decline(&p.id, cx))
                            .child(save),
                    );
            }
            Stage::Saving { .. } => {
                card = card.child(
                    row()
                        .justify_between()
                        .child(note("Saving privately…"))
                        .child(decline(&p.id, cx)),
                )
            }
            Stage::Offered => return root,
        }
        div()
            .size_full()
            .bg(ui::CARD)
            .text_color(ui::TEXT)
            .font_family(".SystemUIFont")
            .flex()
            .items_center()
            .justify_center()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(move |s, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => s.end_secret(&id, "cancelled", cx),
                    "enter" => (),
                    _ => return,
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(card.focus_trap("private-keys", &self.focus))
    }

    pub(in crate::shell) fn secrets_panel(&self, cx: &mut Context<Self>) -> Div {
        if self.secrets.providers.edit.is_some() {
            return self.providers_view(cx);
        }
        let project = self
            .spaces
            .get(self.active)
            .map(|s| space_id(&s.project.root));
        let mut grants = self
            .secrets
            .grants
            .iter()
            .filter(|g| Some(&g.grant.scope().project) == project.as_ref())
            .peekable();
        let active = grants.peek().is_some();
        column()
            .w_full()
            .gap(px(14.))
            .when(!active, |d| d.child(self.providers_view(cx)))
            .child(title("Private requests"))
            .child(note(
                "When a local agent requests a secret, choose Review in the chat. \
                 Enter a value or choose 1Password and read one field. Globe keeps \
                 your input out of conversation history.",
            ))
            .child(note(
                "A code stays in memory for one Android pairing. Temporary files \
                 require separate permission. Programs running as you can read \
                 them until the run ends or 10 minutes pass.",
            ))
            .child(title("Access in this project").mt(px(8.)))
            .when(grants.peek().is_none(), |d| {
                d.child(note("No active grants."))
            })
            .children(grants.enumerate().map(|(index, g)| {
                let kind = if g.grant.is_file() {
                    "Temporary files"
                } else {
                    "Android pairing"
                };
                row()
                    .bg(ui::RAISED)
                    .rounded(px(10.))
                    .p(px(14.))
                    .child(
                        column()
                            .flex_1()
                            .gap(px(3.))
                            .child(title(format!("{kind} · {}", g.label)))
                            .child(note(g.origin.clone()))
                            .child(note(format!("Expires by {}", g.expires_at))),
                    )
                    .child(
                        button(format!("secret-revoke-{index}"), "Revoke")
                            .danger()
                            .acts_on(g.id.clone())
                            .on_click(cx.listener(|s, id: &String, _, cx| s.cancel_secret(id, cx))),
                    )
            }))
            .when(active, |d| d.child(self.providers_view(cx)))
    }
}

fn decline(id: &str, cx: &Context<Shell>) -> ui::Button {
    button("secret-decline", "Decline")
        .acts_on(id.to_owned())
        .on_click(cx.listener(|s, id: &String, _, cx| s.end_secret(id, "declined", cx)))
}

impl Pending {
    fn field(
        &self,
        i: usize,
        entry: &Entry,
        accounts: Option<&globe_core::credentials::Config>,
        cx: &Context<Shell>,
    ) -> Div {
        let spec = self
            .request
            .fields
            .as_ref()
            .and_then(|fields| fields.get(i));
        let label = spec.map_or_else(
            || {
                if self.request.delivery() == Delivery::File {
                    "Value".to_owned()
                } else {
                    "Android pairing code".to_owned()
                }
            },
            |field| {
                format!(
                    "{} · {}{}",
                    field.label,
                    field.name,
                    if field.optional == Some(true) {
                        " (optional)"
                    } else {
                        ""
                    }
                )
            },
        );
        let placeholder = match spec {
            Some(field) => &field.placeholder,
            None => &self.request.placeholder,
        };
        let source = |text: &'static str, use_op: bool| {
            button(format!("secret-source-{i}"), text)
                .small()
                .quiet()
                .acts_on(self.id.clone())
                .on_click(
                    cx.listener(move |s, id: &String, w, cx| s.secret_source(id, i, use_op, w, cx)),
                )
        };
        let field = column().gap(px(5.)).mt(px(4.));
        match entry {
            Entry::Input {
                state,
                reference,
                provider,
            } => {
                let label_row = row()
                    .child(title(label.clone()).flex_1())
                    .child(if *reference {
                        source("Enter value", false)
                    } else {
                        source("Use 1Password", true)
                    });
                field
                    .child(label_row)
                    .when_some(
                        accounts.filter(|c| *reference && !c.providers().is_empty()),
                        |d, accounts| {
                            let choices = std::iter::once(None)
                                .chain(accounts.providers().keys().cloned().map(Some));
                            d.child(row().flex_wrap().children(choices.enumerate().map(
                                |(index, name)| {
                                    let label = name
                                        .clone()
                                        .unwrap_or_else(|| "Current account (CLI)".into());
                                    button(format!("secret-provider-{i}-{index}"), label)
                                        .small()
                                        .selected(&name == provider)
                                        .acts_on(((self.id.clone(), state.entity_id()), name))
                                        .on_click(cx.listener(
                                            move |s,
                                                  ((id, input), name): &(
                                                (String, EntityId),
                                                Option<String>,
                                            ),
                                                  w,
                                                  cx| {
                                                s.select_secret_provider(
                                                    id,
                                                    i,
                                                    *input,
                                                    name.clone(),
                                                    w,
                                                    cx,
                                                );
                                            },
                                        ))
                                },
                            )))
                        },
                    )
                    .when_some(placeholder.as_ref().filter(|_| !*reference), |d, text| {
                        d.child(note(format!("Agent hint · {text}")))
                    })
                    .child(
                        row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(state).aria_label(label).w_full()),
                            )
                            .when(*reference, |d| {
                                d.child(
                                    button(format!("secret-read-{i}"), "Read once")
                                        .small()
                                        .when(state.read(cx).text().len() == 0, |b| {
                                            b.off("Enter a 1Password field reference first.")
                                        })
                                        .acts_on((self.id.clone(), state.entity_id()))
                                        .on_click(cx.listener(
                                            move |s, (id, input): &(String, EntityId), w, cx| {
                                                s.secret_read(id, i, *input, w, cx)
                                            },
                                        )),
                                )
                            }),
                    )
            }
            Entry::Reading(_) => field.child(title(label)).child(
                row()
                    .justify_between()
                    .child(note("Waiting for 1Password…"))
                    .child(source("Cancel read", false)),
            ),
            Entry::Ready(_) => field.child(title(label)).child(
                row()
                    .justify_between()
                    .child(note("Ready from 1Password").text_color(ui::GOOD))
                    .child(source("Clear", false)),
            ),
        }
    }
}
