use super::*;

const INK: u32 = 0xf2f3f5;
const DIM: u32 = 0xb6b9be;
const LINE: u32 = 0x383b40;

fn row() -> Div {
    div().flex().items_center().gap(px(9.)).min_w_0()
}
fn column() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
fn fill() -> Div {
    div().flex_1().min_w_0()
}
fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(DIM))
        .text_size(px(14.))
        .line_height(px(21.))
        .child(text.into())
}
fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(INK))
        .font_weight(FontWeight::BOLD)
        .text_size(px(23.))
        .line_height(px(30.))
        .child(text.into())
}

impl Team {
    pub(super) fn dismiss(&mut self) {
        self.dialog = None;
        self.fields.clear();
        self.invitation = None;
        self.copied = false;
    }
    pub(super) fn open_dialog(&mut self, d: Dialog, w: &mut Window, cx: &mut Context<Self>) {
        self.dismiss();
        self.toggles.remove("admin");
        if d == Dialog::Host {
            self.toggles.remove("github");
            self.toggles.remove("runner");
        }
        let fields: &[(&str, &str)] = match d {
            Dialog::Host => &[("Workspace name", &self.name), ("Your display name", "")],
            Dialog::Join => &[
                ("Local socket path", ""),
                ("Single-use invitation code", ""),
            ],
            Dialog::Invite => &[("Teammate’s display name", "")],
            Dialog::Channel => &[("Channel name", "")],
            Dialog::Track => &[("Pull request number", "")],
            Dialog::CreatePr => &[
                ("Title", ""),
                ("Target branch", "main"),
                ("Description (optional)", ""),
            ],
            _ => &[],
        };
        for (title, initial) in fields {
            let secret = d == Dialog::Join && !self.fields.is_empty();
            let field = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder((*title).to_owned())
                    .default_value((*initial).to_owned())
                    .masked(secret)
            });
            self.fields.push(field);
        }
        self.dialog = Some(d);
        if let Some(input) = self.fields.first() {
            input.focus_handle(cx).focus(w, cx);
        } else {
            w.blur(cx);
        }
    }

    fn button(&self, label: &str, act: Act, primary: bool, cx: &Context<Self>) -> Stateful<Div> {
        let danger = matches!(act, Act::Decline)
            || primary && matches!(self.dialog, Some(Dialog::Revoke(_) | Dialog::Disconnect));
        let (bg, hover) = if danger {
            (0xa63548, 0xc94459)
        } else if primary {
            (0x007a5a, 0x008965)
        } else {
            (0x292c31, 0x35383d)
        };
        self.action(
            row()
                .h(px(34.))
                .justify_center()
                .px(px(13.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(if primary { bg } else { 0x484b52 }))
                .bg(rgb(bg))
                .text_color(rgb(INK))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(13.5))
                .child(label.to_owned())
                .hover(move |s| s.bg(rgb(hover))),
            act,
            cx,
        )
        .aria_label(label.to_owned())
    }

    fn check(&self, key: &str, title: &str, cx: &Context<Self>) -> Stateful<Div> {
        let on = self.toggles.contains(key);
        self.action(
            row()
                .child(
                    row()
                        .justify_center()
                        .size(px(17.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(if on { 0x008f6a } else { 0x70747b }))
                        .when(on, |s| s.bg(rgb(0x00805e)).child(icon("check", 13., INK))),
                )
                .child(title.to_string()),
            Act::Toggle(key.to_owned()),
            cx,
        )
        .aria_label(title.to_owned())
    }

    fn titlebar(&self, cx: &Context<Self>) -> Div {
        let drag = || fill().h_full().window_control_area(WindowControlArea::Drag);
        let mut bar = row()
            .w_full()
            .h(px(42.))
            .flex_shrink_0()
            .pl(px(if cfg!(target_os = "macos") { 88. } else { 13. }))
            .pr(px(15.))
            .bg(rgb(0x15171a))
            .border_b_1()
            .border_color(rgb(0x303236))
            .child(drag().max_w(px(165.)));
        let Some(v) = self.view.as_ref() else {
            return bar.child(note("Team messages")).child(drag());
        };
        let tool = |key: &str, act, title: &str| {
            self.action(
                row()
                    .size(px(28.))
                    .rounded(px(5.))
                    .justify_center()
                    .hover(|s| s.bg(rgb(LINE)))
                    .child(icon(key, 17., INK)),
                act,
                cx,
            )
            .aria_label(title.to_owned())
        };
        bar = bar.child(tool("arrow-left", Act::Back, "Back"));
        let field = row()
            .flex_1()
            .min_w_0()
            .h(px(28.))
            .rounded(px(6.))
            .px(px(10.))
            .child(icon("search", 15., INK));
        if self.searching {
            bar = bar.child(
                field
                    .bg(rgb(0x303237))
                    .child(
                        fill().child(
                            Input::new(&self.search_box)
                                .appearance(false)
                                .bordered(false)
                                .w_full(),
                        ),
                    )
                    .child(tool("x", Act::Search, "Close search")),
            );
        } else {
            bar = bar.child(
                self.action(
                    field
                        .bg(rgb(0x4e5054))
                        .hover(|s| s.bg(rgb(0x595c61)))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.5))
                                .child(format!("Search {}", v.name)),
                        ),
                    Act::Search,
                    cx,
                )
                .aria_label("Search team messages"),
            );
        }
        bar.child(drag().max_w(px(175.)))
            .when(self.busy, |s| s.child(note("Working…")))
            .child(tool(
                "circle-question-mark",
                Act::Open(Dialog::Access),
                "Team permissions",
            ))
            .child(tool(
                "settings",
                Act::Open(Dialog::Settings),
                "Team settings",
            ))
    }

    fn landing(&self, cx: &Context<Self>) -> Div {
        let title = if self.client.is_some() {
            "Connecting to your team"
        } else if self.busy {
            "Opening team messages"
        } else {
            "Team messages"
        };
        let mut panel = column()
            .w(px(460.))
            .gap(px(16.))
            .child(
                row()
                    .child(icon("messages-square", 21., 0x62d6b3))
                    .child(note(self.name.clone()).truncate()),
            )
            .child(heading(title));
        if self.client.is_some() {
            panel = panel
                .child(note(
                    "Globe reconnects automatically while the host’s team window is open.",
                ))
                .child(
                    row()
                        .child(self.button("Try again", Act::Retry, true, cx))
                        .child(self.button(
                            "Connection settings",
                            Act::Open(Dialog::Settings),
                            false,
                            cx,
                        )),
                );
        } else if !self.busy {
            panel=panel.child(note("Create a workspace for this project or use an invitation from a teammate. Your personal agent chats stay separate."))
                .child(row().child(self.button("Create workspace",Act::Open(Dialog::Host),true,cx))
                    .child(self.button("Join a team",Act::Open(Dialog::Join),false,cx))
                    .when(self.notice.is_some(),|s|s.child(self.button("Retry",Act::Retry,false,cx))));
        }
        column()
            .flex_1()
            .justify_center()
            .items_center()
            .child(panel)
    }
    fn modal(&self, d: &Dialog, cx: &Context<Self>) -> Stateful<Div> {
        let v = self.view.as_ref();
        let repo = v
            .and_then(|v| v.repo.as_deref())
            .unwrap_or("GitHub sharing is off");
        let by_number = |n| v.and_then(|v| v.pulls.iter().find(|p| p.number == n));
        let pr_details = |n| {
            by_number(n)
                .map(|p| {
                    format!(
                        "{repo} #{n} · {}\n{} → {}\n{}",
                        p.title,
                        p.head.chars().take(12).collect::<String>(),
                        p.base,
                        p.checks
                    )
                })
                .unwrap_or_default()
        };
        let (title,info,submit):(&str,String,&str)=match d{
            Dialog::Host=>("Create a workspace","You’ll host this team from Globe. Keep this window open so teammates can connect.".into(),"Create workspace"),
            Dialog::Join=>("Join a team","Enter the socket on this computer. For a remote host, use the local end of your SSH tunnel.".into(),"Join team"),
            Dialog::Invite=>("Invite a teammate","Contributors can chat, open pull requests and request reruns. Give each person their own invitation.".into(),"Create invitation"),
            Dialog::Invitation=>("Invitation ready","Copy the code now and share it privately. It works once, expires in 24 hours and won’t be shown again.".into(),""),
            Dialog::Revoke(id)=>("Revoke access?",format!("{} will lose access to this workspace, including any unused invitation. Existing messages will stay.",v.and_then(|v|v.member(*id)).map(|m|m.name.as_str()).unwrap_or("This teammate")),"Revoke access"),
            Dialog::Channel=>("Create a channel","Everyone in this workspace can read and write here. Use lowercase letters, numbers, hyphens or underscores.".into(),"Create channel"),
            Dialog::Track=>("Track a pull request",format!("Globe will share the latest status and check results from {repo} in a read-only channel."),"Track PR"),
            Dialog::CreatePr=>("Open a pull request",format!("Use your GitHub account to submit the current branch of {} to {repo}. Push it to origin first.",self.name),"Create PR"),
            Dialog::Request(n)=>("Request a rerun?",format!("{}\n\nAn admin will review this request before any jobs run.",pr_details(*n)),"Request rerun"),
            Dialog::Review(id)=>("Review rerun request",v.and_then(|v|v.runs.iter().find(|r|r.id==*id)).map(|r|format!("{}\n\nApprove to rerun failed GitHub Actions jobs with your GitHub admin account.",pr_details(r.number))).unwrap_or_default(),"Approve and rerun"),
            Dialog::Merge(n)=>("Merge pull request?",format!("{}\n\nOrbit will check the revision and your repository admin access again, then merge using your GitHub account.",pr_details(*n)),"Merge PR"),
            Dialog::Prompt=>("Send to the project lead?","The lead can delegate to a project worker. Admins can read the prompt and reply. Linked PR channels show when work starts and finishes.".into(),"Send prompt"),
            Dialog::Settings=>("Team settings",format!("{}\n{repo}",v.map(|v|v.name.as_str()).unwrap_or(&self.name)),""),
            Dialog::Access=>("Who can do what?","Everyone can message teammates, open pull requests and request a rerun. PR channels are read-only.\n\nWorkspace admins can invite or revoke members, create channels and direct the project lead. Approving a rerun or merging also requires GitHub repository admin access.\n\nDMs are visible to the participants in Globe. The host controls the files on disk. Personal coding agents stay private.".into(),""),
            Dialog::Disconnect=>("Disconnect this computer?","Your local team credential and unsent drafts will be removed. Ask an admin to revoke the old membership and invite you again to reconnect.".into(),"Disconnect"),
        };
        let mut panel = column()
            .w(px(490.))
            .max_w(relative(0.95))
            .rounded(px(12.))
            .bg(rgb(0x222529))
            .border_1()
            .border_color(rgb(0x41444b))
            .shadow_lg()
            .p(px(24.))
            .gap(px(14.))
            .child(heading(title))
            .child(note(info));
        for (n, field) in self.fields.iter().enumerate() {
            let label = match (d, n) {
                (Dialog::Host, 0) => "Workspace",
                (Dialog::Host, _) => "Your name",
                (Dialog::Join, 0) => "Local socket",
                (Dialog::Join, _) => "Invitation code",
                (Dialog::CreatePr, 0) => "Title",
                (Dialog::CreatePr, 1) => "Target branch",
                (Dialog::CreatePr, _) => "Description",
                (Dialog::Invite, _) => "Display name",
                (Dialog::Channel, _) => "Channel name",
                _ => "PR number",
            };
            panel = panel.child(
                column()
                    .gap(px(5.))
                    .child(div().font_weight(FontWeight::MEDIUM).child(label))
                    .child(Input::new(field).aria_label(label).w_full()),
            );
        }
        match d {
            Dialog::Host => {
                panel = panel
                    .child(self.check("github", "Share GitHub pull requests and check results", cx))
                    .child(self.check("runner", "Connect a trusted project lead", cx));
                if self.toggles.contains("runner") {
                    panel=panel.child(note("Requires the host’s GLOBE_TEAM_LEAD executable. All workspace admins can send it prompts."));
                }
            }
            Dialog::Invite => {
                panel =
                    panel.child(self.check("admin", "Give this person workspace admin access", cx));
                if self.toggles.contains("admin") {
                    panel = panel.child(note(
                        "Admins can invite and revoke teammates and prompt the project lead.",
                    ));
                }
            }
            Dialog::Settings | Dialog::Invitation => {
                if matches!(d, Dialog::Invitation) {
                    panel = panel.child(row().child(self.button(
                        "Copy invitation code",
                        Act::CopyCode,
                        true,
                        cx,
                    )));
                }
                if let Some(client) = &self.client {
                    let hint = if client.hosting() {
                        "Host socket · Keep this window open to share"
                    } else {
                        "Local connection socket"
                    };
                    panel = panel.child(
                        column().gap(px(5.)).child(note(hint)).child(
                            row()
                                .child(
                                    fill()
                                        .truncate()
                                        .child(client.endpoint().display().to_string()),
                                )
                                .child(self.button("Copy path", Act::CopyPath, false, cx)),
                        ),
                    );
                    if matches!(d, Dialog::Settings) {
                        if v.is_some() {
                            panel = panel.child(
                                row()
                                    .child(self.button("People", Act::Go(Page::Members), false, cx))
                                    .child(self.button(
                                        "Permissions",
                                        Act::Open(Dialog::Access),
                                        false,
                                        cx,
                                    )),
                            );
                        }
                        if !client.hosting() {
                            panel = panel.child(row().child(self.button(
                                "Disconnect…",
                                Act::Open(Dialog::Disconnect),
                                false,
                                cx,
                            )));
                        }
                    }
                }
                if self.copied {
                    panel = panel.child(note("Copied to clipboard."));
                }
            }
            Dialog::Prompt => {
                panel = panel.child(
                    div()
                        .id("lead-preview")
                        .max_h(px(140.))
                        .overflow_y_scroll()
                        .child(self.draft_text(cx)),
                )
            }
            _ => {}
        }
        if let Some(n) = &self.notice {
            panel = panel.child(note(n.clone()).text_color(rgb(0xffafaa)));
        }
        let mut buttons = row().mt(px(5.)).justify_end();
        if self.busy {
            buttons = buttons.child(note("Working…"))
        } else {
            buttons = buttons.child(self.button(
                if submit.is_empty() { "Done" } else { "Cancel" },
                Act::Close,
                false,
                cx,
            ));
            if matches!(d, Dialog::Review(_)) {
                buttons = buttons.child(self.button("Decline", Act::Decline, false, cx));
            }
            if !submit.is_empty() {
                buttons = buttons.child(self.button(submit, Act::Confirm, true, cx));
            }
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x00000099))
            .id("team-modal")
            .overflow_y_scroll()
            .child(
                column()
                    .min_h_full()
                    .w_full()
                    .py(px(18.))
                    .justify_center()
                    .items_center()
                    .child(panel.flex_shrink_0().child(buttons)),
            )
    }
}

impl Render for Team {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.next_id.set(0);
        let mut root = column()
            .relative()
            .size_full()
            .bg(rgb(0x1b1d21))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .on_key_down(cx.listener(|team, event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "escape" && !team.busy {
                    if team.dialog.is_some() {
                        team.press(Act::Close, w, cx)
                    } else if team.searching {
                        team.press(Act::Search, w, cx)
                    }
                }
            }))
            .child(self.titlebar(cx));
        if let Some(n) = &self.notice
            && self.dialog.is_none()
        {
            root = root.child(
                row()
                    .w_full()
                    .px(px(16.))
                    .py(px(9.))
                    .bg(rgb(0x40352d))
                    .child(fill().child(n.clone()))
                    .child(self.action(row().child(icon("x", 16., INK)), Act::Dismiss, cx)),
            );
        }
        root = root.child(if let Some(v) = &self.view {
            views::workspace(self, v, w, cx)
        } else {
            self.landing(cx)
        });
        if let Some(dialog) = &self.dialog {
            root = root.child(self.modal(dialog, cx));
        }
        root
    }
}
