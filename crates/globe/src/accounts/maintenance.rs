//! Provider binaries are installed only from this native confirmation card.
//! Project files, remote messages and ACP responses cannot request an install.
use crate::{
    press::Fixed,
    ui::{self, button},
};
use globe_core::login_shell::managed::{Cli, Source};
use gpui::{prelude::*, *};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(crate) struct Manager {
    cli: Cli,
    phase: Phase,
}

enum Phase {
    Looking,
    Ready(Source),
    Working(Arc<AtomicBool>),
    Finished { message: String, failed: bool },
}

#[derive(Clone, Copy)]
pub(crate) enum Event {
    Closed,
    Changed,
}

impl EventEmitter<Event> for Manager {}

impl Drop for Manager {
    fn drop(&mut self) {
        if let Phase::Working(cancel) = &self.phase {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Manager {
    pub(crate) fn begin(cli: Cli, cx: &mut Context<Self>) -> Self {
        if cx.background_executor().is_test() {
            return Self {
                cli,
                phase: Phase::Ready(Source::Missing),
            };
        }
        cx.spawn(async move |view, cx| {
            let source = cx.background_spawn(async move { cli.source() }).await;
            let _ = view.update(cx, |view, cx| {
                view.phase = match source {
                    Ok(source) => Phase::Ready(source),
                    Err(error) => Phase::Finished {
                        message: error.to_owned(),
                        failed: true,
                    },
                };
                cx.notify();
            });
        })
        .detach();
        Self {
            cli,
            phase: Phase::Looking,
        }
    }

    pub(crate) fn working(&self) -> bool {
        matches!(&self.phase, Phase::Working(_))
    }

    fn start(&mut self, rollback: bool, cx: &mut Context<Self>) {
        let Phase::Ready(source) = &self.phase else {
            return;
        };
        if *source == Source::External
            || (rollback
                && !matches!(
                    source,
                    Source::Managed {
                        previous: Some(_),
                        ..
                    }
                ))
        {
            return;
        }
        let expected = source.clone();
        let cli = self.cli;
        let cancel = Arc::new(AtomicBool::new(false));
        self.phase = Phase::Working(cancel.clone());
        cx.notify();
        if cx.background_executor().is_test() {
            return;
        }
        let (done, finished) = async_channel::bounded::<()>(1);
        cx.on_app_quit({
            let cancel = cancel.clone();
            move |_, _| {
                cancel.store(true, Ordering::Relaxed);
                let finished = finished.clone();
                async move {
                    let _ = finished.recv().await;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            let changed = cx
                .background_spawn(async move {
                    let result = if rollback {
                        cli.rollback(&expected)
                    } else {
                        cli.install(&expected, &cancel)
                    };
                    drop(done);
                    result.map(|source| (source == expected, source))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                let (message, failed) = match changed {
                    Ok((same, Source::Managed { version, .. })) => {
                        if !same {
                            cx.emit(Event::Changed);
                        }
                        let message = if same {
                            format!("Version {version} is current.")
                        } else if rollback {
                            format!("Restored version {version}. New sessions will use it.")
                        } else {
                            format!("Installed version {version}. New sessions will use it.")
                        };
                        (message, false)
                    }
                    Ok(_) => (
                        "Your CLI selection changed. Refresh before trying again.".into(),
                        true,
                    ),
                    Err(error) => (error.to_owned(), true),
                };
                view.phase = Phase::Finished { message, failed };
                cx.notify();
            });
        })
        .detach();
    }

    fn provider(&self) -> (&'static str, &'static str, &'static str) {
        match self.cli {
            Cli::Claude => (
                "Claude Code",
                "Anthropic at downloads.claude.ai",
                "https://code.claude.com/docs/en/setup",
            ),
            Cli::Codex => (
                "Codex",
                "OpenAI’s GitHub releases, with version information from npm",
                "https://developers.openai.com/codex/cli/",
            ),
            Cli::Antigravity => (
                "Antigravity CLI",
                "Google Cloud Storage and Google’s Antigravity update service",
                "https://antigravity.google/docs/getting-started",
            ),
        }
    }
}

impl Render for Manager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, origin, guide) = self.provider();
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .items_center()
            .justify_end();
        let description = match &self.phase {
            Phase::Looking => "Looking for an existing installation…".to_owned(),
            Phase::Working(cancel) => {
                let stopped = cancel.load(Ordering::Relaxed);
                row = row.child(
                    button("cancel-cli-download", "Cancel")
                        .small()
                        .when(stopped, |b| b.off("Stopping…"))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Phase::Working(stop) = &view.phase {
                                stop.store(true, Ordering::Relaxed);
                                cx.notify();
                            }
                        })),
                );
                if stopped {
                    "Stopping…".into()
                } else {
                    "Checking and verifying the private installation…".into()
                }
            }
            Phase::Ready(Source::External) => {
                row = row.child(
                    button("external-cli-guide", "Update guide ↗")
                        .small()
                        .acts_on(guide)
                        .on_click(|url, _, cx| cx.open_url(url)),
                );
                format!(
                    "Your {name} installation is managed outside Globe. Use the same installer or package manager to update it."
                )
            }
            Phase::Ready(source) => {
                let (title, action) = match source {
                    Source::Managed { version, previous } => {
                        if let Some(previous) = previous {
                            row = row.child(
                                button("rollback-cli", format!("Restore {previous}"))
                                    .small()
                                    .acts_on(previous.clone())
                                    .on_click(cx.listener(|view, _, _, cx| view.start(true, cx))),
                            );
                        }
                        (
                            format!("{name} {version} is installed."),
                            "Check and update",
                        )
                    }
                    _ => (format!("Install {name} for Globe?"), "Install"),
                };
                row = row.child(
                    button("confirm-cli", action)
                        .main()
                        .small()
                        .acts_on((self.cli.command(), action))
                        .on_click(cx.listener(|view, _, _, cx| view.start(false, cx))),
                );
                format!(
                    "{title} Globe downloads from {origin}, verifies the published checksum and saves a private copy under ~/.local/share/globe-ade/providers. Your terminal settings stay unchanged."
                )
            }
            Phase::Finished { message, .. } => message.clone(),
        };
        if !self.working() {
            let title = if matches!(
                self.phase,
                Phase::Ready(Source::Missing | Source::Managed { .. })
            ) {
                "Cancel"
            } else {
                "Done"
            };
            row = row.child(
                button("dismiss-cli", title)
                    .small()
                    .quiet()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Closed))),
            );
        }
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(9.))
            .bg(ui::RAISED)
            .p(px(10.))
            .text_size(px(13.))
            .line_height(px(18.))
            .when(
                matches!(self.phase, Phase::Finished { failed: true, .. }),
                |d| d.text_color(ui::DANGER),
            )
            .child(description)
            .child(row)
    }
}
