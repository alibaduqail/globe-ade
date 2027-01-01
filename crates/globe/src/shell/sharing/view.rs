use super::{CopyItem, Pairing, Panel, Permission, Serial, Shell, State};
use crate::{
    glyph,
    ui::{self, button, pt},
};
use gpui::{prelude::*, *};

const PERMISSIONS: [(Permission, &str, &str, &str); 11] = [
    (
        Permission::Tailnet,
        "local-server-tailscale",
        "Private network via Tailscale",
        "Share over HTTPS on your tailnet at port 8443. Off keeps access local.",
    ),
    (
        Permission::GitWrite,
        "local-server-git",
        "Git changes",
        "Stage, unstage and commit in this project and repositories shared for Git changes.",
    ),
    (
        Permission::Operate,
        "local-server-operate",
        "Supervise agents",
        "Start and stop agents, send messages and answer requests.",
    ),
    (
        Permission::Changes,
        "local-server-changes",
        "Saved changes",
        "Read recorded patches and recent tool activity.",
    ),
    (
        Permission::McpApps,
        "local-server-mcp-apps",
        "Interactive MCP apps",
        "Also turns on Supervise agents. Interactive tools on this project’s HTTP servers can change data outside Globe.",
    ),
    (
        Permission::Workflows,
        "local-server-workflows",
        "Project workflows",
        "Read run status. Turn on Supervise agents to allow starts, signals, cancellation and private drafts where host policy permits.",
    ),
    (
        Permission::Issues,
        "local-server-issues",
        "Project issues",
        "Read issues and comments from this project’s origin, including private issues.",
    ),
    (
        Permission::EditIssues,
        "local-server-edit-issues",
        "Edit project issues",
        "Create, close and reopen issues and post public comments using your tracker account.",
    ),
    (
        Permission::Files,
        "local-server-files",
        "Tracked file previews",
        "Read tracked text, plus Git status in this project and shared repositories.",
    ),
    (
        Permission::EditFiles,
        "local-server-edit-files",
        "Edit tracked files",
        "Read and replace tracked text, including scripts and configuration.",
    ),
    (
        Permission::Terminal,
        "local-server-terminal",
        "Terminal with full shell access",
        "Run commands as you, including outside this project, without approval.",
    ),
];

pub(super) fn detail(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(pt(13.))
        .line_height(pt(18.))
        .text_color(ui::MUTED)
        .child(text.into())
}

impl Shell {
    pub(in crate::shell) fn local_server_panel(&self, cx: &Context<Self>) -> Div {
        let page = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_color(ui::TEXT);
        let draft = self.share_draft();
        let Some(grant) = self.sharing.pinned().or(draft.as_ref()) else {
            return page.child(detail(
                "Open a project folder to share its conversations on this computer.",
            ));
        };
        let id = Serial(self.sharing.generation);
        let state = &self.sharing.state;
        let (status, color) = match state {
            State::Starting(_) => ("Starting…", ui::WARNING),
            State::Serving { .. } => ("On", ui::GOOD),
            State::Stopping(_) => ("Stopping…", ui::MUTED),
            _ => ("Off", ui::MUTED),
        };
        let path = ui::path(&grant.root).replace(['\r', '\n'], " ");
        let target = ui::said(
            "local-server-project",
            Role::Status,
            &format!("Local server {status} for {} in {path}", grant.name),
        )
        .flex_1()
        .min_w_0()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .truncate()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::STRONG)
                        .child(grant.name.clone()),
                )
                .child(detail(status).flex_shrink_0().text_color(color)),
        )
        .child(detail(path).truncate().text_ellipsis_start());
        let action = if draft.is_some() {
            button("local-server-start", "Start server")
                .main()
                .name(format!("Start local server for {}", grant.name))
                .when(grant.host.is_none(), |s| {
                    s.off("Local sharing is unavailable in this window.")
                })
                .acts_on(grant.clone())
                .on_click(cx.listener(|shell, shown, _, cx| shell.start_local_server(shown, cx)))
        } else {
            button("local-server-stop", "Stop server")
                .danger()
                .name(format!("Stop local server for {}", grant.name))
                .when(matches!(state, State::Stopping(_)), |s| {
                    s.off("Stopping the server…")
                })
                .acts_on(id)
                .on_click(cx.listener(|shell, id, _, cx| {
                    shell.sharing.stop(*id);
                    cx.notify();
                }))
        };
        let page = page.child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(target)
                .child(action),
        );
        let mut page = page.child(detail(if grant.extras.iter().all(|p| *p == Permission::Tailnet) {
            "The token gives read-only access to sent messages in this project’s visible conversations, even when agent history sharing is off."
        } else {
            "Anyone with the token can read this project’s visible conversations, even when agent history sharing is off, and use the access below."
        }));
        if let State::Failed(root, reason) = state
            && *root == grant.root
        {
            page = page.child(detail(reason.clone()).text_color(ui::DANGER));
        }
        if let State::Serving { share, copied, .. } = state {
            let copy = |selector: &'static str, label: &'static str, item| {
                button(selector, label)
                    .when(self.sharing.issuing.is_some(), |b| {
                        b.off("Creating a link…")
                    })
                    .acts_on(id)
                    .on_click(
                        cx.listener(move |shell, id, _, cx| shell.copy_local_server(*id, item, cx)),
                    )
            };
            let feedback = match copied {
                _ if self.sharing.issuing.is_some() => "Creating a private link…",
                _ if self.sharing.link_failed => "Could not create a link. Try again.",
                Some(CopyItem::AgentUrl) => {
                    "MCP URL copied. Add it to your app, then copy a sign-in code."
                }
                Some(CopyItem::Pair(Pairing::Agent)) => {
                    "One-use MCP code copied. Paste it only on the Globe approval page within five minutes."
                }
                Some(CopyItem::Pair(Pairing::RevokeAgents)) => {
                    "Outside apps disconnected. Their codes have expired."
                }
                Some(CopyItem::Browser) => {
                    "Opened in your browser. The paired session lasts up to 24 hours."
                }
                Some(CopyItem::Pair(Pairing::Guest)) => {
                    "Guest link copied. Guests can read conversations for 15 minutes."
                }
                Some(CopyItem::Pair(Pairing::Suggestions(_))) => {
                    "Suggestion link copied. For 15 minutes the guest can read conversations and suggest messages for this chat. You send or decline each one here."
                }
                Some(CopyItem::Pair(_)) => {
                    "Pairing link copied. The paired session lasts up to 24 hours."
                }
                Some(CopyItem::Token) => "Token copied to the clipboard. Keep it private.",
                Some(CopyItem::Address) => {
                    "Address copied. Copying the token will replace it on your clipboard."
                }
                None => "Copying the token puts it on your clipboard. Keep it private.",
            };
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(ui::RAISED)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family(ui::code(cx))
                                    .text_size(pt(13.))
                                    .mr_auto()
                                    .child(share.origin().to_owned()),
                            )
                            .child(copy(
                                "local-server-address",
                                "Copy address",
                                CopyItem::Address,
                            ))
                            .child(copy("local-server-token", "Copy token", CopyItem::Token)),
                    )
                    .child(
                        detail(format!(
                            "One-use links expire after five minutes. A new link replaces the previous unused link. Web and guest links open {}.",
                            if grant.frontend.is_some() { "your custom frontend at this address" } else { "app.t3.codes" },
                        )),
                    )
                    .child(
                        div().flex().flex_wrap().gap(px(8.))
                            .when(grant.frontend.is_some(), |row| {
                                row.child(copy("local-server-open", "Open in browser", CopyItem::Browser))
                            })
                            .child(copy("local-server-pair", "Pair Globe", CopyItem::Pair(Pairing::Native)))
                            .child(copy("local-server-web-pair", "Pair web", CopyItem::Pair(Pairing::Web))
                                .when(grant.access().edit_issues, |b| b.off("Web links cannot grant issue editing.")))
                            .child(copy("local-server-guest", "Read-only guest link", CopyItem::Pair(Pairing::Guest))),
                    )
                    .child(self.suggestions_section(id, cx))
                    .child(div().font_weight(FontWeight::SEMIBOLD).mt(px(8.)).child("Connect an outside app"))
                    .child(detail(if grant.access().operate {
                        "Add the MCP URL in your app and sign in with OAuth. You can allow read-only access or supervised turns."
                    } else {
                        "Add the MCP URL in your app and sign in with OAuth for read-only access to this project."
                    }))
                    .child(detail("Outside apps can also read this device’s saved theme colors and sidebar row layout. Custom names and IDs stay local. Stopping this server disconnects every app."))
                    .child(div().flex().flex_wrap().gap(px(8.))
                        .child(copy("local-server-mcp-url","Copy MCP URL",CopyItem::AgentUrl))
                        .child(copy("local-server-mcp-code","Copy sign-in code",CopyItem::Pair(Pairing::Agent)))
                        .child(copy("local-server-mcp-revoke","Revoke outside apps",CopyItem::Pair(Pairing::RevokeAgents))))
                    .child(
                        ui::said("local-server-feedback", Role::Status, feedback)
                            .child(detail(feedback)),
                    ),
            );
        }
        let mut permissions = div().w_full().flex().flex_col();
        for (permission, selector, label, help) in PERMISSIONS {
            let on = grant.extras.contains(&permission);
            if draft.is_none() && !on {
                continue;
            }
            let description = detail(help).when(
                matches!(
                    permission,
                    Permission::EditIssues
                        | Permission::Workflows
                        | Permission::McpApps
                        | Permission::EditFiles
                        | Permission::Terminal
                        | Permission::GitWrite
                ),
                |s| s.text_color(ui::WARNING),
            );
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(12.))
                .border_t_1()
                .border_color(ui::BORDER)
                .py(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(label))
                        .child(description),
                );
            if draft.is_some() {
                row = row.child(
                    ui::switch(selector, label, on)
                        .name(format!("{label}. {help}"))
                        .when(
                            permission == Permission::EditIssues && grant.frontend.is_some(),
                            |s| s.off("A custom frontend can’t edit issues."),
                        )
                        .acts_on(grant.clone())
                        .on_click(cx.listener(move |shell, shown, _, cx| {
                            shell.edit_grant(shown, permission, cx)
                        })),
                );
            } else {
                row = row.child(detail("Allowed").text_color(ui::GOOD));
            }
            permissions = permissions.child(row);
        }
        let note = if draft.is_none() {
            "Stop the server to change access. Closing this window ends the session."
        } else if grant.host.is_none() {
            "Local sharing is unavailable in this window."
        } else {
            "Closing this window ends the session. Starting again creates a new token."
        };
        page.when(draft.is_some() || !grant.extras.is_empty(), |page| {
            page.child(permissions)
        })
        .child(self.frontend_section(grant, draft.is_some(), cx))
        .child(detail(note))
    }

    pub(in crate::shell) fn local_server_note(&self, cx: &Context<Self>) -> Option<Div> {
        let grant = self.sharing.pinned()?;
        let label = match (&self.sharing.state, self.sharing.suggestions.pending()) {
            (State::Starting(_), _) => "Starting local server…",
            (State::Serving { .. }, 0) => "Local server on",
            (State::Serving { .. }, 1) => "Local server on · 1 suggestion",
            (State::Serving { .. }, _) => "Local server on · suggestions waiting",
            (State::Stopping(_), _) => "Stopping local server…",
            _ => return None,
        };
        let open =
            button("local-server-note", format!("{label} for {}", grant.name))
                .quiet()
                .w_full()
                .h(px(44.))
                .justify_start()
                .gap(px(9.))
                .bg(ui::SIDE_SELECTED)
                .child(glyph::SERVER.draw(px(16.), ui::STRONG))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(div().truncate().child(label))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(ui::SIDE_MUTED)
                                .child(grant.name.clone()),
                        ),
                )
                .acts_on(Serial(self.sharing.generation))
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.open_panel(Panel::LocalServer, window, cx)
                }));
        Some(div().mt(px(8.)).flex_shrink_0().child(open))
    }
}
