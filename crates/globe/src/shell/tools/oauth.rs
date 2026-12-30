use super::*;
use globe_core::policy::{self, Capability};
use globe_engine::mcp_gateway::{self, Approval};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) enum SignIn {
    Checking,
    Review {
        approval: Box<Approval>,
        id: Entity<InputState>,
        secret: Entity<InputState>,
    },
    Waiting {
        cancel: Arc<AtomicBool>,
    },
}

impl Drop for Tools {
    fn drop(&mut self) {
        self.cancel_sign_in();
    }
}

impl Tools {
    pub(in crate::shell) fn cancel_sign_in(&mut self) {
        if let Some(stage) = self.sign_in.take() {
            if let SignIn::Waiting { cancel } = stage {
                cancel.store(true, Ordering::Release);
            }
            self.pending = None;
            self.revision += 1;
        }
    }
}

impl Shell {
    pub(super) fn oauth_action(
        &self,
        name: &str,
        server: &Server,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        self.tools.scope.as_ref()?;
        let signed = match &server.transport {
            Transport::OAuth { .. } => true,
            Transport::Http { headers, .. }
                if headers.is_empty()
                    && cfg!(target_os = "macos")
                    && policy::current().allows(Capability::McpGateway) =>
            {
                false
            }
            _ => return None,
        };
        let (id, label) = if signed {
            ("sign-out", "Sign out")
        } else {
            ("sign-in", "Sign in…")
        };
        Some(
            button(format!("tools-{id}-{name}"), label)
                .small()
                .when(self.tools.pending.is_some(), |b| b.off("Checking tools…"))
                .acts_on((name.to_owned(), Serial(self.tools.revision)))
                .on_click(cx.listener(move |s, (name, _): &(String, Serial), w, cx| {
                    if signed {
                        s.sign_out_tool(name, w, cx);
                    } else {
                        s.begin_sign_in(name, w, cx);
                    }
                })),
        )
    }

    fn sign_out_tool(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.tools.scope.as_deref() else {
            return;
        };
        let mut config = self.tools.config.clone();
        let Some(server) = config
            .project_settings_overrides
            .get_mut(project)
            .and_then(|p| p.mcp_servers.get_mut(name))
        else {
            return;
        };
        let Transport::OAuth { url, .. } = &server.transport else {
            return;
        };
        server.enabled = false;
        server.transport = Transport::Http {
            url: url.clone(),
            headers: BTreeMap::new(),
        };
        self.load_tools(Some(config), window, cx);
    }

    fn begin_sign_in(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.tools.scope.clone() else {
            return;
        };
        let Some(root) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
        else {
            return;
        };
        if self.tools.pending.is_some()
            || self.tools.editor.is_some()
            || self.tools.sign_in.is_some()
        {
            return;
        }
        let name = name.to_owned();
        let expected = self.tools.config.clone();
        let lookup = cx.background_spawn(async move {
            if Config::read(&root)? != expected {
                return Err("The server changed. Reload Tools before signing in.".into());
            }
            mcp_gateway::discover(&root, &scope, &name)
        });
        self.tools.error = None;
        self.tools.remove = None;
        self.tools.discovered = None;
        self.tools.revision += 1;
        self.tools.sign_in = Some(SignIn::Checking);
        self.page_scroll.set_offset(Point::default());
        self.tools.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let result = lookup.await;
            let _ = this.update_in(cx, |s, w, cx| {
                s.tools.pending = None;
                match result {
                    Ok(approval) => {
                        let id = cx.new(|cx| InputState::new(w, cx).placeholder("Client ID"));
                        let secret = cx.new(|cx| {
                            InputState::new(w, cx)
                                .masked(true)
                                .placeholder("Client secret")
                        });
                        s.tools.sign_in = Some(SignIn::Review {
                            approval: Box::new(approval),
                            id,
                            secret,
                        });
                    }
                    Err(error) => {
                        s.tools.sign_in = None;
                        s.tools.error = Some(error);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn authorize_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(SignIn::Review {
            approval,
            id,
            secret,
        }) = self.tools.sign_in.take()
        else {
            return;
        };
        let id = id.read(cx).value().trim().to_owned();
        let password = secret.read(cx).value().to_string();
        secret.update(cx, |input, cx| input.set_value("", window, cx));
        let cancel = Arc::new(AtomicBool::new(false));
        self.tools.sign_in = Some(SignIn::Waiting {
            cancel: cancel.clone(),
        });
        let prepare = cx.background_spawn(async move { approval.authorize(id, password) });
        self.tools.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let done = match prepare.await {
                Ok(pending) => {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    if this
                        .update_in(cx, |_, _, cx| cx.open_url(pending.url()))
                        .is_err()
                    {
                        return;
                    }
                    cx.background_spawn(async move { pending.finish(&cancel) })
                        .await
                }
                Err(error) => Err(error),
            };
            let _ = this.update_in(cx, |s, w, cx| {
                s.tools.pending = None;
                s.tools.sign_in = None;
                match done {
                    Ok(()) => s.load_tools(None, w, cx),
                    Err(error) => s.tools.error = Some(error),
                }
                w.focus(&s.focus, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn sign_in_view(&self, stage: &SignIn, cx: &Context<Self>) -> Div {
        let body = column().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Sign in for this project"),
        );
        let body = match stage {
            SignIn::Checking => body.child(hint("Checking the server’s sign-in options…")),
            SignIn::Waiting { .. } => body.child(hint(
                "Finish signing in with your browser. This request expires in five minutes.",
            )),
            SignIn::Review {
                approval,
                id,
                secret,
            } => {
                let scopes = if approval.scopes().is_empty() {
                    "Server defaults"
                } else {
                    approval.scopes()
                };
                body.child(hint("MCP server")).child(approval.resource().to_owned())
                    .child(hint("Sign-in provider")).child(approval.issuer().to_owned())
                    .child(hint("Requested access")).child(scopes.to_owned())
                    .child(hint("Continue only if you trust both addresses. Globe keeps this project’s credentials in macOS Keychain."))
                    .child(hint("Leave both fields empty for automatic registration, or enter your registered OAuth client."))
                    .child(Input::new(id).aria_label("OAuth client ID").w_full())
                    .child(Input::new(secret).aria_label("OAuth client secret").w_full())
                    .child(row().child(button("tools-open-browser","Continue in browser").main()
                        .acts_on(id.entity_id())
                        .on_click(cx.listener(|s,_,w,cx|s.authorize_tool(w,cx)))))
            }
        };
        body.child(
            row().child(
                button("tools-cancel-sign-in", "Cancel")
                    .quiet()
                    .acts_on(Serial(self.tools.revision))
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.tools.cancel_sign_in();
                        w.focus(&s.focus, cx);
                        cx.notify();
                    })),
            ),
        )
    }
}
