use super::{Login, Server, Target, environments::Navigate};
use crate::{
    glyph,
    press::{Fixed, Press},
    shell::reading::Find,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, Textarea};
use t3_client::{Command, Decision};

impl Server {
    #[cfg(target_os = "macos")]
    pub(in crate::shell) fn latest_readable_reply(
        &self,
        cx: &App,
    ) -> Option<crate::shell::voice::read_aloud::Reply> {
        if !matches!(self.panel, super::inspect::Panel::Conversation) {
            return None;
        }
        let thread = self.summary()?;
        self.transcript
            .read(cx)
            .latest_readable_reply(self.transcript.downgrade(), &thread.id)
    }

    pub(super) fn sign_in(&self, cx: &mut Context<Self>) -> Div {
        let pairing = self.login == Login::Pairing;
        let route = self.routes.editing();
        let mut form = div().w_full().max_w(px(456.)).flex().flex_col().gap(px(12.))
            .text_size(px(14.))
            .child(div().text_size(px(23.)).font_weight(FontWeight::SEMIBOLD).child(if route { "Connect another route" } else { "Connect to a T3 Code server" }))
            .child(div().text_color(ui::MUTED).line_height(px(21.)).child(if route {
                "Enter a trusted HTTPS or Tailscale address for this server. Globe checks the server ID before signing in, then saves both addresses and switches to the new route."
            } else {
                "Browse projects and run agents on the server. Globe keeps your session in memory to reconnect until you disconnect or close the app."
            }))
            .child(div().mt(px(5.)).child("Server address"))
            .child(Input::new(&self.endpoint).aria_label("Server address").w_full())
            .child(div().flex().gap(px(5.)).children([
                ("use-token", "Session token", Login::Bearer),
                ("use-pairing", "Pairing code or link", Login::Pairing)
            ].into_iter().map(|(id, label, kind)| {
                button(id, label).small().quiet().selected(self.login == kind)
                    .acts_on(id).on_click(cx.listener(move |s, _, window, cx| {
                        if s.login != kind {
                            s.credential = Self::password(window, cx);
                            s.login = kind;
                            cx.notify();
                        }
                        s.credential.focus_handle(cx).focus(window, cx);
                    }))
            })))
            .child(Input::new(&self.credential).aria_label(if pairing { "Pairing code or link" } else { "Session token" }).w_full())
            .child(div().text_size(px(12.)).line_height(px(18.)).text_color(ui::MUTED)
                .child(if pairing { "Use an unused pairing code or direct pairing link for this address. Remote connections require HTTPS." } else { "Use a token issued by this server. Remote connections require HTTPS." }));
        if let Some(message) = if route {
            self.routes.error()
        } else {
            self.problem.as_deref()
        } {
            form = form.child(div().text_color(ui::DANGER).child(message.to_owned()));
        }
        form.child(
            button(
                "connect-direct",
                if route {
                    "Sign in and switch"
                } else {
                    "Connect"
                },
            )
            .main()
            .acts_on(self.endpoint.read(cx).value())
            .on_click(cx.listener(|s, _, w, cx| s.connect(w, cx))),
        )
    }

    fn bar(&self, cx: &Context<Self>) -> Div {
        let mut bar = div()
            .debug_selector(|| "environment-header".into())
            .flex()
            .h(px(48.))
            .px(px(14.))
            .flex_shrink_0()
            .items_center()
            .gap(px(10.))
            .border_b_1()
            .border_color(ui::BORDER)
            .text_size(px(13.))
            .when(cfg!(target_os = "macos"), |bar| bar.pl(px(84.)))
            .child(
                button("back-to-local", "Local")
                    .small()
                    .quiet()
                    .tip("Return to local projects")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Navigate::Local))),
            )
            .when(
                !self.confirming_disconnect
                    && (self.config.is_some()
                        || !self.peers.is_empty()
                        || !self.routes.saved.is_empty()
                            && self.link.is_none()
                            && !self.retry.active()),
                |bar| {
                    bar.child(
                        button("server-picker", "Servers")
                            .small()
                            .quiet()
                            .selected(self.choosing_server)
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.choosing_server = !s.choosing_server;
                                if s.choosing_server {
                                    s.detach_terminal();
                                    s.clear_diff_find();
                                } else {
                                    s.cancel_route(w, cx);
                                    s.focus(w, cx);
                                }
                                cx.notify();
                            })),
                    )
                },
            )
            .child(div().text_color(ui::FAINT).child("/"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        self.config
                            .as_ref()
                            .map_or_else(|| "Environments".into(), |c| c.label.clone()),
                    ),
            );
        if self.retry.active() {
            bar = bar.child(div().text_size(px(12.)).text_color(ui::WARNING).child(
                if self.retry.waiting() || self.retry.opening() {
                    "Reconnecting…"
                } else {
                    "Offline"
                },
            ));
            if !self.retry.opening() {
                bar = bar.child(
                    button("retry-connection", "Retry now")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, w, cx| s.retry_now(w, cx))),
                );
            }
        } else if let Some(config) = &self.config {
            bar = bar.child(
                div()
                    .text_size(px(12.))
                    .text_color(if self.link.is_some() {
                        ui::GOOD
                    } else {
                        ui::DANGER
                    })
                    .child(if self.reconnecting && self.link.is_some() {
                        "Connecting…"
                    } else if self.link.is_none() {
                        "Disconnected"
                    } else if config.can_operate
                        || config.can_write_git
                        || config.can_edit_issues
                        || config.can_write_files
                        || config.can_use_terminal
                    {
                        "Connected"
                    } else {
                        "Read only"
                    }),
            );
        }
        if self.link.is_none()
            && self.ssh.is_none()
            && !self.choosing_server
            && (self.config.is_some() || self.retry.active())
            && !self.reconnecting
        {
            bar = bar.child(
                button(
                    "reconnect",
                    if self.retry.active() {
                        "Sign in"
                    } else {
                        "Reconnect"
                    },
                )
                .small()
                .acts_on(Fixed)
                .on_click(cx.listener(|s, _, w, cx| {
                    s.clear_diff_find();
                    s.retry = Default::default();
                    s.reconnecting = true;
                    if let Some(origin) = s.preferred_route() {
                        s.choose_address(&origin, w, cx);
                    }
                    s.focus(w, cx);
                    cx.notify();
                })),
            );
        }
        if self.link.is_some() || self.config.is_some() || self.retry.active() {
            let label = if self.config.is_some() {
                "Disconnect"
            } else {
                "Cancel"
            };
            bar = bar.child(
                button("disconnect", label)
                    .small()
                    .acts_on(label)
                    .on_click(cx.listener(|s, _, w, cx| s.disconnect(w, cx))),
            );
        }
        bar
    }

    fn sidebar(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let server = cx.entity();
        let rows = uniform_list(
            "environment-threads",
            self.filtered.len(),
            move |range, _, cx| {
                let view = server.read(cx);
                let weak = server.downgrade();
                range
                    .filter_map(|i| {
                        let thread = view.filtered.get(i)?;
                        let key = thread.id.clone();
                        let project = view
                            .project(&thread.project_id)
                            .map_or("Project", |p| &p.title)
                            .to_string();
                        let selected =
                            matches!(&view.selected, Some(Target::Thread(id)) if id == &key);
                        let topic = view.topic(thread).map(globe_core::readable::visible);
                        let weak = weak.clone();
                        let status = if thread.placement.snoozed_until.is_some() {
                            "Snoozed".to_owned()
                        } else if thread.placement.settled_override.as_deref() == Some("settled") {
                            "Settled".to_owned()
                        } else {
                            thread.status.clone()
                        };
                        Some(
                            div()
                                .id(("connected-thread", i))
                                .debug_selector(move || format!("connected-thread-{i}"))
                                .h(px(71.))
                                .w_full()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .gap(px(3.))
                                .px(px(10.))
                                .role(Role::Button)
                                .aria_selected(selected)
                                .aria_label(match &topic {
                                    Some(name) => format!("{}, topic {name}", thread.title),
                                    None => thread.title.clone(),
                                })
                                .when_some(topic.as_ref(), |row, name| {
                                    row.tooltip(ui::Tip::view(format!("Topic · {name}")))
                                })
                                .cursor_pointer()
                                .rounded(px(9.))
                                .when(selected, |s| s.bg(ui::SIDE_SELECTED))
                                .hover(|s| s.bg(ui::SIDE_HOVER))
                                .text_size(px(13.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_size(px(11.))
                                        .text_color(ui::MUTED)
                                        .when(thread.placement.pinned_at.is_some(), |s| {
                                            s.child(div().text_color(ui::ACCENT).child("Pinned"))
                                        })
                                        .child(div().flex_1().min_w_0().truncate().child(project))
                                        .child(
                                            div()
                                                .when(thread.active_run_id.is_some(), |s| {
                                                    s.text_color(ui::ACCENT)
                                                })
                                                .child(status),
                                        ),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(thread.title.clone()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(5.))
                                        .text_size(px(11.))
                                        .text_color(ui::FAINT)
                                        .when_some(topic, |line, name| {
                                            line.child(
                                                div()
                                                    .debug_selector(move || {
                                                        format!("connected-topic-{i}")
                                                    })
                                                    .min_w_0()
                                                    .flex_shrink_0()
                                                    .max_w(relative(0.68))
                                                    .truncate()
                                                    .text_color(ui::ACCENT)
                                                    .child(format!("#{name}")),
                                            )
                                        })
                                        .child(div().min_w_0().truncate().child(
                                            thread.branch.clone().unwrap_or_else(|| {
                                                thread.model_selection.model.clone()
                                            }),
                                        )),
                                )
                                .acts_on(key)
                                .on_click(move |id, w, cx| {
                                    let _ = weak.update(cx, |s, cx| {
                                        s.select(Target::Thread(id.clone()), w, cx)
                                    });
                                }),
                        )
                    })
                    .collect()
            },
        )
        .flex_1()
        .min_h_0()
        .w_full();
        div()
            .flex()
            .flex_col()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .px(px(9.))
            .py(px(11.))
            .border_r_1()
            .border_color(ui::BORDER)
            .bg(ui::SIDEBAR)
            .gap(px(9.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(&self.search)
                                .aria_label("Search server threads")
                                .w_full(),
                        ),
                    )
                    .when(self.can_operate(), |bar| {
                        bar.child(
                            button("new-connected-thread", "New thread")
                                .icon(glyph::COMPOSE)
                                .quiet()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.detach_terminal();
                                    s.clear_diff_find();
                                    s.choosing_project = true;
                                    s.picking_model = false;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(rows)
            .when_some(self.issue_project(), |s, project| {
                s.child(
                    button("remote-issues", "Issues")
                        .quiet()
                        .small()
                        .acts_on(project.id.clone())
                        .on_click(cx.listener(|s, id: &String, w, cx| s.open_issues(id, w, cx))),
                )
            })
            .when(self.can_read_archive(), |s| {
                s.child(
                    button("remote-archive-list", "Archived")
                        .quiet()
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, _, cx| s.open_archive(cx))),
                )
            })
            .when(self.filtered.is_empty(), |s| {
                s.child(
                    div()
                        .text_center()
                        .text_color(ui::MUTED)
                        .text_size(px(13.))
                        .child("No threads"),
                )
            })
    }

    fn projects(&self, cx: &mut Context<Self>) -> Div {
        let mut list = div()
            .id("server-projects")
            .size_full()
            .overflow_y_scroll()
            .p(px(28.))
            .child(
                div()
                    .text_size(px(19.))
                    .mb(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Choose a project"),
            );
        let mut found = false;
        if let Some(shell) = &self.shell {
            for (i, project) in shell
                .projects
                .iter()
                .filter(|p| p.archived_at.is_none())
                .enumerate()
            {
                found = true;
                let id = project.id.clone();
                list = list.child(
                    button(("remote-project", i), project.title.clone())
                        .quiet()
                        .w_full()
                        .h(px(49.))
                        .justify_start()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .gap(px(3.))
                                .child(div().truncate().child(project.title.clone()))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(ui::FAINT)
                                        .child(project.workspace_root.clone()),
                                ),
                        )
                        .acts_on(id)
                        .on_click(cx.listener(|s, id: &String, w, cx| {
                            s.select(Target::New(id.clone()), w, cx)
                        })),
                );
            }
        }
        if !found {
            list = list.child("Add a project on the server first.");
        }
        if self.selected.is_some() {
            list = list.child(
                button("cancel-server-project", "Cancel")
                    .mt(px(12.))
                    .acts_on(Fixed)
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.choosing_project = false;
                        cx.notify();
                    })),
            );
        }
        div().size_full().child(list)
    }

    fn approval(&self, cx: &Context<Self>) -> Option<Div> {
        let thread = self.detail.as_ref()?;
        let approval = thread.approvals.first()?;
        let mut actions = div().flex().flex_wrap().gap(px(5.));
        if self.can_operate() {
            for (index, option) in approval.options.iter().enumerate() {
                let key = (
                    thread.id.clone(),
                    (approval.id.clone(), format!("{:?}", option.decision)),
                );
                let decision = option.decision;
                actions = actions.child(
                    button(("server-approval", index), option.label.clone())
                        .small()
                        .when(decision == Decision::Accept, ui::Button::main)
                        .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                        .when_some(option.warning.clone(), |b, warning| b.tip(warning))
                        .acts_on(key)
                        .on_click(cx.listener(
                            move |s, (thread, (request, _)): &(String, (String, String)), _, cx| {
                                let current = s.detail.as_ref().and_then(|t| t.approvals.first());
                                if current.is_some_and(|a| {
                                    a.id == *request
                                        && a.options.iter().any(|o| o.decision == decision)
                                }) {
                                    let cmd = Command::Respond {
                                        thread_id: thread.clone(),
                                        request_id: request.clone(),
                                        decision,
                                    };
                                    s.act(thread, cmd, cx);
                                }
                            },
                        )),
                );
            }
        }
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(9.))
                .p(px(12.))
                .rounded(px(12.))
                .border_1()
                .border_color(ui::ASKS)
                .bg(ui::RAISED)
                .text_size(px(13.))
                .child(
                    div()
                        .text_color(ui::WARNING)
                        .child(format!("Approval needed · {}", approval.kind)),
                )
                .child(
                    div()
                        .id("remote-request")
                        .max_h(px(132.))
                        .overflow_y_scroll()
                        .whitespace_normal()
                        .child(approval.prompt.clone()),
                )
                .child(actions),
        )
    }

    pub(super) fn selection_key(&self) -> (&'static str, String) {
        match &self.selected {
            Some(Target::Thread(id)) => ("thread", id.clone()),
            Some(Target::New(id)) => (
                match self.workspace {
                    t3_client::Workspace::Root => "root",
                    t3_client::Workspace::Worktree => "worktree",
                },
                id.clone(),
            ),
            None => ("none", String::new()),
        }
    }

    fn composer(&self, cx: &Context<Self>) -> Div {
        let weak = cx.weak_entity();
        let summary = self.summary();
        let new = matches!(self.selected, Some(Target::New(_)));
        let choice = self.selected_model();
        let agent = self.host_agent();
        let model = choice.map_or_else(
            || "Choose model".to_owned(),
            |m| {
                if m.instance_id == "orbitExternal" {
                    return "Private host agent".to_owned();
                }
                let name = self
                    .config
                    .as_ref()
                    .and_then(|config| {
                        config
                            .providers
                            .iter()
                            .find(|p| p.instance_id == m.instance_id)?
                            .display_name
                            .as_deref()
                    })
                    .unwrap_or(if agent { "Host agent" } else { &m.instance_id });
                format!("{name} · {}", m.model)
            },
        );
        let mode = match summary.map(|t| t.runtime_mode.as_str()) {
            _ if agent && summary.is_some_and(|t| t.interaction_mode == "plan") => {
                "Agent-managed · Plan"
            }
            _ if agent => "Agent-managed",
            Some("full-access") => "Full access",
            Some("auto-accept-edits") => "Auto-accept edits",
            Some("auto") => "Auto",
            Some("approval-required") | None => "Supervised",
            Some(other) => other,
        };
        let mut controls = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .items_center()
            .text_size(px(12.))
            .text_color(ui::MUTED)
            .child(div().min_w_0().flex_1().truncate().child(mode.to_owned()));
        #[cfg(target_os = "macos")]
        if self.voice_draft().is_some() {
            controls = controls.children(crate::shell::voice::microphone(Some(&self.draft), cx));
        }
        if self.upload_allowed() {
            controls = controls.child(
                button("remote-image", self.upload_label())
                    .small()
                    .quiet()
                    .icon(if self.file_upload_allowed() {
                        glyph::FILES
                    } else {
                        glyph::PICTURE
                    })
                    .tip(self.upload_label())
                    .when(self.pending.is_some() || self.preparing.is_some(), |b| {
                        b.off("Wait for the current operation")
                    })
                    .acts_on(self.selection_key())
                    .on_click(cx.listener(|s, _, window, cx| s.pick_images(window, cx))),
            );
        }
        controls = controls.child(
            button("pick-server-model", model.clone())
                .quiet()
                .small()
                .max_w(relative(0.56))
                .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                .child(div().truncate().child(model))
                .child(glyph::OPEN.draw(px(14.), ui::MUTED))
                .acts_on(self.selection_key())
                .on_click(cx.listener(|s, _, w, cx| s.toggle_model_picker(w, cx))),
        );
        if let Some(t) = summary
            && let Some(run) = &t.active_run_id
        {
            controls = controls.child(
                button("interrupt-remote", "Stop")
                    .small()
                    .danger()
                    .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                    .acts_on((t.id.clone(), run.clone()))
                    .on_click(cx.listener(|s, (id, run): &(String, String), _, cx| {
                        if s.summary().and_then(|t| t.active_run_id.as_ref()) == Some(run) {
                            s.act(
                                id,
                                Command::Interrupt {
                                    thread_id: id.clone(),
                                    run_id: run.clone(),
                                },
                                cx,
                            );
                        }
                    })),
            );
        }
        let run = summary.and_then(|t| t.active_run_id.clone());
        use t3_client::Steering::{InterruptAndRestart, Live};
        let steering = self.steer.as_ref().map(|target| target.mode);
        let unavailable = self.unavailable_model();
        for (mode, id, name, tip) in [
            (
                Live,
                "remote-toggle-steer",
                "Steer",
                "Send your message to the running turn",
            ),
            (
                InterruptAndRestart,
                "remote-toggle-restart",
                "Restart",
                "Stop this turn and run your message first",
            ),
        ] {
            let selected = steering == Some(mode);
            let target = self.delivery_target(mode);
            if !selected && target.is_none() {
                continue;
            }
            controls = controls.child(
                button(id, name)
                    .small()
                    .quiet()
                    .selected(selected)
                    .tip(if selected {
                        "Clear this delivery selection"
                    } else {
                        tip
                    })
                    .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                    .acts_on((self.selection_key(), (self.steer.clone(), target.clone())))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.steer = if selected { None } else { target.clone() };
                        cx.notify();
                    })),
            );
        }
        let waiting_for_agent = self.waiting_for_host_agent();
        let label = match (steering, run.is_some()) {
            (Some(Live), _) => "Steer now",
            (Some(InterruptAndRestart), _) => "Restart now",
            _ if waiting_for_agent => "Send",
            (_, true) => "Queue",
            _ => "Send",
        };
        let waiting = if self.pending.is_some() {
            Some("Waiting for the server")
        } else if !self.recovery.is_empty() {
            Some("Review the draft attachments first")
        } else if self.delivery_changed() {
            Some("The active run changed. Clear the delivery selection first.")
        } else if waiting_for_agent {
            Some("Wait for this agent to finish its turn")
        } else if !new && self.detail.is_none() {
            Some("Loading the conversation")
        } else if self.preparing.is_some() {
            Some("Preparing attachments")
        } else if unavailable || choice.is_none() || self.picking_model {
            Some("Choose an available model")
        } else if self.draft.read(cx).value().trim().is_empty() && self.images.is_empty() {
            Some(if self.file_upload_allowed() {
                "Write a message or attach a file"
            } else if self.upload_allowed() {
                "Write a message or attach an image"
            } else {
                "Write a message"
            })
        } else {
            None
        };
        let controls = controls.child(
            button("remote-send", label)
                .main()
                .when(run.is_none(), |b| b.icon(glyph::UP))
                .when(run.is_some(), |b| b.small())
                .when_some(waiting, ui::Button::off)
                .acts_on((
                    (
                        (self.selection_key(), run),
                        (
                            self.steer.clone(),
                            if self.plan { "plan" } else { "default" },
                        ),
                    ),
                    choice.map(|m| (m.instance_id.clone(), m.model.clone())),
                ))
                .on_click(cx.listener(|s, _, _, cx| s.submit(cx))),
        );
        div()
            .key_context("RemoteDraft")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            // PressEnter owns submission. An unhandled Enter can otherwise
            // insert a newline after we record the outgoing text. The
            // acknowledgement would then preserve it as a newer draft.
            .on_action(|key: &gpui_component::input::Enter, _, cx| {
                if key.shift {
                    cx.propagate();
                } else {
                    cx.stop_propagation();
                }
            })
            .p(px(12.))
            .bg(ui::RAISED)
            .border_1()
            .border_color(ui::BORDER)
            .rounded(px(16.))
            .on_drop(cx.listener(|server, dropped: &ExternalPaths, w, cx| {
                let images = dropped
                    .paths()
                    .iter()
                    .take(globe_core::session::attachments::MAX_FILES + 1)
                    .cloned()
                    .map(crate::pictures::Origin::File)
                    .collect();
                server.add_images(images, w, cx);
            }))
            .children(self.queue_controls(cx))
            .children(self.recovery_row(cx))
            .children(self.image_row(cx))
            .when(unavailable, |panel| {
                panel.child(
                    div()
                        .debug_selector(|| "server-model-unavailable".into())
                        .text_size(px(12.))
                        .text_color(ui::WARNING)
                        .child("This model is unavailable. Choose another or refresh the list."),
                )
            })
            .child(
                Textarea::new(&self.draft)
                    .aria_label("Message remote agent")
                    .on_paste(move |item, w, cx| {
                        weak.update(cx, |server, cx| server.paste_images(item, w, cx))
                            .unwrap_or(true)
                    })
                    .bordered(false)
                    .appearance(false)
                    .w_full(),
            )
            .child(controls)
    }

    fn conversation(&self, cx: &mut Context<Self>) -> Div {
        if self.choosing_project {
            return self.projects(cx);
        }
        let title = match &self.selected {
            Some(Target::Thread(_)) => self
                .summary()
                .map_or_else(|| "Thread".into(), |t| t.title.clone()),
            Some(Target::New(id)) => format!(
                "{}   /   New thread",
                self.project(id).map_or("Project", |p| p.title.as_str())
            ),
            None => {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(ui::MUTED)
                    .child("Choose a thread");
            }
        };
        let mut bottom = div()
            .w_full()
            .max_w(px(825.))
            .px(px(20.))
            .pb(px(18.))
            .flex()
            .flex_col()
            .gap(px(8.));
        if matches!(self.panel, super::inspect::Panel::Conversation)
            && crate::chat::activity::Preferences::get(cx).calls.hidden()
            && self.summary().is_some_and(|s| s.active_run_id.is_some())
            && self
                .detail
                .as_ref()
                .is_some_and(|t| t.approvals.is_empty() && t.questions.is_empty())
        {
            bottom = bottom.child(
                div()
                    .id("connected-thinking")
                    .debug_selector(|| "connected-thinking".into())
                    .role(Role::Status)
                    .aria_label("Thinking")
                    .text_color(ui::MUTED)
                    .text_size(ui::pt(13.))
                    .child("Thinking"),
            );
        }
        if let Some(message) = self
            .summary()
            .and_then(|t| t.last_error.as_ref())
            .filter(|s| !s.is_empty())
        {
            bottom = bottom.child(
                div()
                    .id("remote-error")
                    .max_h(px(76.))
                    .overflow_y_scroll()
                    .text_color(ui::DANGER)
                    .text_size(px(13.))
                    .child(globe_core::readable::visible(message).into_owned()),
            );
        }
        if let Some(approval) = self.approval(cx).or_else(|| self.questions(cx)) {
            bottom = bottom.child(approval);
            if self.can_operate()
                && let Some(summary) = self.summary()
                && let Some(run) = &summary.active_run_id
            {
                bottom = bottom.child(
                    button("stop-waiting", "Stop waiting run")
                        .danger()
                        .small()
                        .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                        .acts_on((summary.id.clone(), run.clone()))
                        .on_click(cx.listener(|s, (id, run): &(String, String), _, cx| {
                            if s.summary().and_then(|t| t.active_run_id.as_ref()) == Some(run) {
                                s.act(
                                    id,
                                    Command::Interrupt {
                                        thread_id: id.clone(),
                                        run_id: run.clone(),
                                    },
                                    cx,
                                );
                            }
                        })),
                );
            }
        } else if self.can_operate() {
            if matches!(self.selected, Some(Target::New(_))) && !self.picking_model {
                let mut locations = div().flex().flex_wrap().gap(px(4.)).items_center();
                for (id, label, choice) in [
                    ("remote-root", "Project folder", t3_client::Workspace::Root),
                    (
                        "remote-worktree",
                        "New worktree",
                        t3_client::Workspace::Worktree,
                    ),
                ] {
                    locations = locations.child(
                        button(id, label)
                            .quiet()
                            .small()
                            .selected(self.workspace == choice)
                            .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                            .acts_on((id, self.selection_key()))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.pending.is_none() {
                                    s.workspace = choice;
                                    cx.notify();
                                }
                            })),
                    );
                }
                if self.plan || self.can_plan() {
                    locations = locations.child(
                        button("remote-plan", "Plan first")
                            .small()
                            .quiet()
                            .selected(self.plan)
                            .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                            .acts_on((
                                self.selection_key(),
                                if self.plan { "plan" } else { "default" },
                            ))
                            .on_click(cx.listener(|s, _, _, cx| {
                                if s.pending.is_none() && (s.plan || s.can_plan()) {
                                    s.plan = !s.plan;
                                    cx.notify();
                                }
                            })),
                    );
                }
                bottom = bottom.child(locations);
            }
            if self.picking_model {
                bottom = bottom.child(self.picker(cx));
            }
            bottom = bottom.child(self.composer(cx));
        }
        let new = matches!(self.selected, Some(Target::New(_)));
        div()
            .flex()
            .flex_col()
            .items_center()
            .size_full()
            .text_size(px(14.))
            .min_h_0()
            .child(
                div()
                    .w_full()
                    .px(px(22.))
                    .py(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .when(self.can_manage(), |bar| {
                        bar.when_some(self.summary(), |bar, t| {
                            bar.child(
                                button("remote-thread-actions", "Thread")
                                    .small()
                                    .when(self.pending.is_some(), |b| {
                                        b.off("Waiting for the server")
                                    })
                                    .acts_on(t.id.clone())
                                    .on_click(cx.listener(|s, id: &String, w, cx| {
                                        s.open_actions(id, w, cx)
                                    })),
                            )
                        })
                    })
                    .when_some(self.summary(), |bar, t| {
                        let location = if t.worktree_path.is_some() {
                            "Worktree"
                        } else {
                            "Project folder"
                        };
                        let label = match &t.branch {
                            Some(branch) => {
                                format!("{location} · {}", globe_core::readable::visible(branch))
                            }
                            None => location.to_owned(),
                        };
                        bar.child(
                            div()
                                .max_w(relative(0.42))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(ui::MUTED)
                                .child(label),
                        )
                    }),
            )
            .when(!new, |root| root.child(self.inspection_tabs(cx)))
            .child(
                div()
                    .min_h_0()
                    .w_full()
                    .flex_1()
                    .when(!new, |s| s.child(self.inspected(cx)))
                    .when(new, |s| {
                        s.flex()
                            .items_center()
                            .justify_center()
                            .p(px(26.))
                            .text_color(ui::MUTED)
                            .child(match (&self.model, self.workspace) {
                                (None, _) => "No installed models available on this server.",
                                (_, t3_client::Workspace::Worktree) => {
                                    "Start at the server project’s current Git commit."
                                }
                                _ => "This thread runs in the server’s project folder.",
                            })
                    }),
            )
            .child(bottom)
    }
}

impl Render for Server {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(editor) = &self.editor {
            return editor.view(self, window, cx);
        }
        let mut page = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(ui::CARD)
            .text_color(ui::TEXT)
            .child(self.bar(cx));
        if self.confirming_disconnect {
            return page.child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(15.))
                    .items_center()
                    .justify_center()
                    .child("Disconnect and discard local drafts? Remote runs continue.")
                    .when(!self.terminals.is_empty(), |page| {
                        page.child(div().max_w(px(440.)).text_center().text_color(ui::WARNING)
                            .child("Server terminals can keep running. Disconnect forgets their links. Stay connected to close them first."))
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(button("stay-connected", "Stay").acts_on(Fixed).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.confirming_disconnect = false;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                button("discard-connection", "Disconnect")
                                    .danger()
                                    .acts_on(Fixed)
                                    .on_click(cx.listener(|s, _, w, cx| s.disconnect(w, cx))),
                            ),
                    ),
            );
        }
        if self.choosing_server {
            return page.child(self.server_picker(cx));
        }
        if self.uncertain {
            page = page.child(div().debug_selector(||"server-delivery-uncertain".into())
                .flex().items_center().gap(px(12.)).px(px(16.)).py(px(6.)).text_size(px(13.)).text_color(ui::WARNING)
                .child(div().flex_1().child("The server may have accepted your last request. Check the result before retrying."))
                .child(button("dismiss-delivery-warning","Dismiss").small().quiet().acts_on(Fixed)
                    .on_click(cx.listener(|s,_,_,cx| { s.uncertain=false; cx.notify(); }))));
        }
        if self.reconnecting || self.config.is_none() || self.shell.is_none() {
            let content = if self.retry.active() {
                div().text_color(ui::MUTED).child("Waiting for the server")
            } else if self.link.is_none() {
                self.sign_in(cx)
            } else {
                div()
                    .text_color(ui::MUTED)
                    .child("Connecting to the server…")
            };
            return page.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(16.))
                    .child(content),
            );
        }
        if let Some(error) = &self.problem {
            page = page.child(
                div()
                    .px(px(20.))
                    .py(px(8.))
                    .text_size(px(13.))
                    .text_color(ui::DANGER)
                    .child(error.clone()),
            );
        }
        if let Some(management) = self.management_view(cx) {
            return page.child(management);
        }
        if let Some(repository) = self.git_view(cx) {
            return page.child(repository);
        }
        let width = (window.viewport_size().width * 0.24).clamp(px(196.), px(286.));
        if !self.choosing_project && matches!(self.panel, super::inspect::Panel::Changes(..)) {
            page = page.on_action(cx.listener(|s, _: &Find, w, cx| s.find_diff(w, cx)));
        } else if !self.choosing_project
            && matches!(self.panel, super::inspect::Panel::Conversation)
            && self.detail.is_some()
        {
            page = page.on_action(cx.listener(|s, _: &Find, w, cx| s.find_chat(w, cx)));
        }
        page.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.sidebar(width, cx))
                .child(div().flex_1().min_w_0().child(self.conversation(cx))),
        )
    }
}
