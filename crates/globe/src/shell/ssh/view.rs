use super::{Grant, Permission, Phase, Shell};
use crate::{
    press::Fixed,
    ui::{self, button, pt},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputState};

const ACCESS: [(Permission, &str, &str, &str); 8] = [
    (
        Permission::Operate,
        "ssh-operate",
        "Supervise agents",
        "Start runs, send messages and pictures, answer requests and stop runs.",
    ),
    (
        Permission::Changes,
        "ssh-changes",
        "Saved changes",
        "Read saved patches and recent tool activity.",
    ),
    (
        Permission::Issues,
        "ssh-issues",
        "Project issues",
        "Read issues and comments from this project’s origin, including private issues.",
    ),
    (
        Permission::EditIssues,
        "ssh-edit-issues",
        "Edit project issues",
        "Create, close and reopen issues and post public comments using the remote host’s tracker account.",
    ),
    (
        Permission::Files,
        "ssh-files",
        "Tracked files",
        "Read tracked text, plus Git status in this project and shared repositories.",
    ),
    (
        Permission::EditFiles,
        "ssh-edit-files",
        "Edit tracked files",
        "Read and replace tracked text, including scripts and configuration.",
    ),
    (
        Permission::GitWrite,
        "ssh-git",
        "Git changes",
        "Stage, unstage and commit in this project and repositories shared for Git changes.",
    ),
    (
        Permission::Terminal,
        "ssh-terminal",
        "Full shell access",
        "Run commands as the remote user outside the project, without agent approval.",
    ),
];

pub(super) fn detail(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(pt(13.))
        .line_height(pt(18.))
        .whitespace_normal()
        .text_color(ui::MUTED)
        .child(text.into())
}

fn field(name: &'static str, input: &Entity<InputState>) -> Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(div().font_weight(FontWeight::MEDIUM).child(name))
        .child(Input::new(input).aria_label(name).w_full())
}

fn destination(grant: &Grant, cx: &App) -> Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        .whitespace_normal()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::STRONG)
                .child(grant.destination.label()),
        )
        .child(detail(grant.request.project.clone()).font_family(ui::code(cx)))
}

impl Shell {
    pub(in crate::shell) fn ssh_panel(&self, cx: &Context<Self>) -> Div {
        if let Err(message) = globe_core::policy::current()
            .require(globe_core::policy::Capability::LinkedEnvironments)
        {
            return detail(message);
        }
        let mut page = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .text_color(ui::TEXT);
        for session in &self.ssh.sessions {
            let (status, action) = match &session.phase {
                Phase::Starting => ("Opening an SSH tunnel…".to_owned(), "Cancel"),
                Phase::Forwarded(port) => (
                    format!("SSH tunnel open · local port {port}"),
                    "Revoke access",
                ),
                Phase::Stopping => ("Closing the SSH tunnel…".to_owned(), "Closing…"),
            };
            let mut access = vec!["Read conversations"];
            for (permission, _, label, _) in ACCESS {
                if session.grant.request.permissions.contains(&permission) {
                    access.push(label);
                }
            }
            page = page.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(ui::BORDER)
                    .pb(px(14.))
                    .child(destination(&session.grant, cx))
                    .child(detail(access.join(" · ")))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(detail(status).mr_auto())
                            .child(
                                button(("ssh-revoke", session.id.0), action)
                                    .name(format!(
                                        "{action} for {}",
                                        session.grant.destination.label()
                                    ))
                                    .danger()
                                    .when(matches!(session.phase, Phase::Stopping), |b| {
                                        b.off("Waiting for SSH to close")
                                    })
                                    .acts_on(session.id)
                                    .on_click(cx.listener(|shell, id, _, cx| {
                                        if let Some(session) =
                                            shell.ssh.sessions.iter_mut().find(|s| &s.id == id)
                                        {
                                            session.revoke();
                                            cx.notify();
                                        }
                                    })),
                            ),
                    ),
            );
        }
        if !self.ssh.sessions.is_empty() {
            page = page.child(detail("Revoking access closes the tunnel and its shared terminals. Accepted agent runs can continue on the host."));
        }
        if let Some(problem) = &self.ssh.problem {
            page = page.child(
                ui::said("ssh-problem", Role::Status, problem)
                    .debug_selector(|| "ssh-problem".into())
                    .child(detail(problem.clone()).text_color(ui::DANGER)),
            );
        }
        if self.ssh.starting() {
            return page.child(detail(
                "Stay on this page to finish connecting. Leaving now cancels this request.",
            ));
        }
        let Some(grant) = &self.ssh.review else {
            return page
                .child(div().text_size(pt(16.)).font_weight(FontWeight::SEMIBOLD).child("Connect to a remote project"))
                .child(detail("Use a known SSH host with a configured key. Globe won’t ask for a password or accept a new host key."))
                .child(div().flex().gap(px(10.)).items_end()
                    .child(field("SSH host or alias", &self.ssh.host).flex_1())
                    .child(field("Port", &self.ssh.port).w(px(110.))))
                .child(field("Remote project", &self.ssh.project))
                .child(self.ssh_projects(cx))
                .child(detail("Open the project in Globe on the host first. The matching globe executable must be on the host’s SSH path."))
                .child(div().flex().child(button("ssh-review", "Review access")
                    .main().acts_on(Fixed)
                    .on_click(cx.listener(|shell, _, window, cx| shell.review_ssh(window, cx)))));
        };
        page = page.child(destination(grant, cx))
            .child(detail("Globe will start a private session over SSH and forward it to this computer’s loopback address. This window can read the project’s conversations. Choose any extra access below."));
        for (permission, selector, label, help) in ACCESS {
            let on = grant.request.permissions.contains(&permission);
            page = page.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(ui::BORDER)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::MEDIUM).child(label))
                            .child(detail(help).when(
                                matches!(
                                    permission,
                                    Permission::Terminal
                                        | Permission::EditIssues
                                        | Permission::EditFiles
                                        | Permission::GitWrite
                                ),
                                |d| d.text_color(ui::WARNING),
                            )),
                    )
                    .child(
                        ui::switch(selector, label, on)
                            .name(format!("{label}. {help}"))
                            .acts_on(grant.clone())
                            .on_click(cx.listener(move |shell, shown, _, cx| {
                                shell.change_ssh_access(shown, permission, cx)
                            })),
                    ),
            );
        }
        page.child(detail(
            "Disconnecting or closing the window ends this session. Reconnect to change access.",
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button("ssh-connect", "Connect over SSH")
                        .main()
                        .acts_on(grant.clone())
                        .on_click(cx.listener(|shell, shown, window, cx| {
                            shell.start_ssh(shown, window, cx)
                        })),
                )
                .child(
                    button("ssh-edit", "Edit destination")
                        .quiet()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.ssh.reset_draft();
                            shell.ssh.host.focus_handle(cx).focus(window, cx);
                            cx.notify();
                        })),
                ),
        )
    }
}
