//! Local service control. Opening this page only asks for status.
use super::Shell;
use crate::{
    cli::service::{self, Action, State, Status},
    open,
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use std::path::PathBuf;

type Operation = fn(Action) -> Result<Status, String>;

#[derive(Default)]
pub(super) struct Service {
    status: Option<Status>,
    confirm: Option<Action>,
    busy: Option<Task<()>>,
    error: Option<String>,
    #[cfg(test)]
    mock: Option<Operation>,
}

fn change(action: Action, repair: bool) -> (&'static str, &'static str, &'static str) {
    match action {
        Action::Install if repair => (
            "service-install",
            "Repair and start",
            "Use this copy of Globe for the login service. This may reconnect the desktop to its local host.",
        ),
        Action::Install => (
            "service-install",
            "Install and start",
            "Install a service for this user and start it now. Enabled schedules and workflows can run while Globe is closed.",
        ),
        Action::Start => (
            "service-start",
            "Start",
            "Start the local host now. Enabled schedules and workflows may resume.",
        ),
        Action::Stop => (
            "service-stop",
            "Stop",
            "Stop the login service for this session. An open window can still run its own host. The service can start again at login.",
        ),
        Action::Restart => (
            "service-restart",
            "Restart",
            "Restart the service and reconnect any open Globe window. Enabled schedules and workflows may resume.",
        ),
        Action::Uninstall => (
            "service-uninstall",
            "Uninstall",
            "Stop the service and remove it from login startup. Your projects, conversations, schedules and workflows stay on this computer.",
        ),
        Action::Status => ("service-refresh", "Refresh", "Check service status."),
    }
}

impl Shell {
    pub(super) fn open_service(&mut self, cx: &mut Context<Self>) {
        self.service.confirm = None;
        self.control_service(Action::Status, cx);
    }

    fn control_service(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.service.busy.is_some()
            || (action != Action::Status && self.service.confirm != Some(action))
        {
            return;
        }
        self.service.confirm = None;
        self.service.error = None;
        let operation: Operation = service::execute;
        #[cfg(test)]
        let operation = self.service.mock.unwrap_or(operation);
        self.service.busy = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { operation(action) }).await;
            let _ = this.update(cx, |shell, cx| {
                let service = &mut shell.service;
                service.busy = None;
                match result {
                    Ok(status) => service.status = Some(status),
                    Err(message) => {
                        if action == Action::Status {
                            service.status = None;
                        }
                        service.error = Some(message);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn service_panel(&self, cx: &mut Context<Self>) -> Div {
        let service = &self.service;
        let loading = service.busy.is_some();
        let mut card = card().child(
            row()
                .justify_between()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Local background host"),
                )
                .child(
                    button("service-refresh", "Refresh")
                        .small()
                        .when(loading, |b| b.off("Wait for the current operation."))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, _, cx| s.open_service(cx))),
                ),
        );
        if loading {
            card = card.child(note("Contacting the service manager…"));
        } else if let Some(status) = service.status.as_ref() {
            let tone = match status.state {
                State::Failed => ui::DANGER,
                State::Running if status.owns_profile => ui::GOOD,
                _ => ui::STRONG,
            };
            card = card.child(note(status.label()).text_color(tone));
            if status.waiting {
                card=card.child(note("The desktop still owns this profile. The service will take over after that host finishes. Your current work keeps running."));
            }
            if status.moved {
                card = card.child(
                    note("Globe moved. Repair the login service to use this copy of the app.")
                        .text_color(ui::WARNING),
                );
            }
            if status.startup_disabled {
                card = card.child(
                    note("Login startup is disabled. Repair the service to enable it again.")
                        .text_color(ui::WARNING),
                );
            }
            let repair = status.moved || status.startup_disabled || status.state == State::Failed;
            if let Some(action) = service.confirm {
                let (_, label, message) = change(action, repair);
                card = card.child(note(message).text_color(ui::STRONG)).child(
                    row()
                        .child(
                            button("service-confirm", label)
                                .when(matches!(action, Action::Uninstall | Action::Stop), |b| {
                                    b.danger()
                                })
                                .when(!matches!(action, Action::Uninstall | Action::Stop), |b| {
                                    b.main()
                                })
                                .acts_on(label)
                                .on_click(
                                    cx.listener(move |s, _, _, cx| s.control_service(action, cx)),
                                ),
                        )
                        .child(
                            button("service-cancel", "Cancel")
                                .quiet()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.service.confirm = None;
                                    cx.notify();
                                })),
                        ),
                );
            } else {
                let actions: &[Action] = match status.state {
                    State::Missing => &[Action::Install],
                    _ if repair => &[Action::Install, Action::Stop, Action::Uninstall],
                    State::Stopped => &[Action::Start, Action::Uninstall],
                    _ => &[Action::Restart, Action::Stop, Action::Uninstall],
                };
                let mut controls = row();
                for &action in actions {
                    let (id, label, _) = change(action, repair);
                    controls = controls.child(
                        button(id, label)
                            .when(matches!(action, Action::Install | Action::Start), |b| {
                                b.main()
                            })
                            .when(action == Action::Uninstall, |b| b.quiet())
                            .acts_on(label)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.service.busy.is_none() {
                                    s.service.confirm = Some(action);
                                    s.service.error = None;
                                    cx.notify();
                                }
                            })),
                    );
                }
                card = card.child(controls);
            }
            if status.state != State::Missing {
                let mut links = row();
                for (id, title, path) in [
                    ("service-log", "Show host log", &status.log),
                    ("service-definition", "Show service file", &status.unit),
                ] {
                    links = links.child(
                        button(id, title)
                            .small()
                            .quiet()
                            .tip(path.to_string_lossy().into_owned())
                            .acts_on(path.clone())
                            .on_click(cx.listener(|s, path: &PathBuf, _, cx| {
                                s.service.error =
                                    open::start(open::Task::Show(path.clone()), cx).err();
                                cx.notify();
                            })),
                    );
                }
                card = card.child(links);
            }
        }
        if let Some(error) = &service.error {
            card = card.child(note(error.clone()).text_color(ui::DANGER));
        }
        let login = if cfg!(target_os = "macos") {
            "Starts when you log in to this Mac and stops at logout. Keep the Mac awake for scheduled work."
        } else {
            "Uses your systemd user session. Running after logout requires lingering. Globe leaves that setting unchanged."
        };
        div().flex().flex_col().w_full().gap(px(16.))
            .child(note("Keep the local host available for enabled schedules and workflows when the Globe window is closed."))
            .child(card)
            .child(note(login))
            .child(note("This service runs as your user. Installing it grants no new project permissions or network access."))
    }
}

fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap(px(12.))
        .rounded(px(12.))
        .bg(ui::RAISED)
        .p(px(16.))
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(8.))
}

fn note(value: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .text_color(ui::MUTED)
        .line_height(px(20.))
        .child(value.into())
}

#[cfg(test)]
mod tests {
    use super::{Action, State, Status};
    use crate::shell::{
        Panel,
        tests::{click, setup},
    };
    use gpui::{TestAppContext, px, size};

    #[gpui::test]
    fn service_controls_require_confirmation_and_refuse_stale_changes(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1180.), px(900.)));
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.service.mock = Some(|action| {
                    let state = match action {
                        Action::Status => State::Missing,
                        Action::Install => State::Running,
                        Action::Stop => return Err("Finish active work first.".into()),
                        _ => return Err("Unexpected action".into()),
                    };
                    Ok(Status {
                        state,
                        moved: false,
                        startup_disabled: false,
                        waiting: false,
                        owns_profile: state == State::Running,
                        unit: "/example/agent".into(),
                        log: "/example/host.log".into(),
                    })
                });
                s.open_panel(Panel::Service, window, cx);
            })
        });
        w.run_until_parked();
        assert!(w.debug_bounds("service-uninstall").is_none());
        click(w, "service-install");
        assert!(w.debug_bounds("service-confirm").is_some());
        click(w, "service-cancel");
        assert!(w.debug_bounds("service-confirm").is_none());
        click(w, "service-install");
        click(w, "service-confirm");
        w.run_until_parked();
        assert!(w.debug_bounds("service-stop").is_some());
        assert!(w.debug_bounds("service-uninstall").is_some());
        click(w, "service-stop");
        click(w, "service-confirm");
        w.run_until_parked();
        w.read(|cx| {
            let service = &shell.read(cx).service;
            assert_eq!(service.error.as_deref(), Some("Finish active work first."));
            assert!(service.confirm.is_none());
            assert_eq!(
                service.status.as_ref().map(|s| s.state),
                Some(State::Running)
            );
        });
    }
}
