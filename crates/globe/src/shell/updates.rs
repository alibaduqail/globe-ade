//! Release checks, authenticated access and downloads each require a native click.
//! The only action on the resulting file is to reveal it in the file manager.
mod download;
mod github;
mod releases;

use super::Shell;
use crate::{
    open,
    press::Fixed,
    ui::{self, button},
};
use github::Source;
use gpui::{prelude::*, *};
use releases::{Archive, Check, Platform, REPOSITORY};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
pub(super) struct Updates {
    checked: Option<(Source, Check)>,
    busy: Option<Busy>,
    error: Option<String>,
    saved: Option<String>,
    copied: Option<String>,
    diagnostic_status: Option<&'static str>,
}

struct Busy {
    downloading: bool,
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Request {
    Check(Source),
    Download(Source, Archive),
}

enum Outcome {
    Checked(Source, Check),
    Saved(PathBuf),
}

impl Request {
    fn run(self, cancel: &AtomicBool) -> Result<Outcome, String> {
        globe_core::policy::current().require(globe_core::policy::Capability::Updates)?;
        match self {
            Self::Check(source) => {
                let check = source
                    .client()?
                    .check(cancel, VERSION, Platform::current())?;
                Ok(Outcome::Checked(source, check))
            }
            Self::Download(source, archive) => {
                let folder = dirs::download_dir()
                    .filter(|p| p.is_dir())
                    .ok_or("Globe could not find your Downloads folder.")?;
                source
                    .client()?
                    .download(&archive, &folder, cancel)
                    .map(Outcome::Saved)
            }
        }
    }
}

impl Shell {
    fn request_update(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.updates.busy.is_some() {
            return;
        }
        let downloading = matches!(request, Request::Download(..));
        self.updates.error = None;
        self.updates.saved = None;
        if !downloading {
            self.updates.checked = None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { request.run(&stop) }).await;
            let _ = this.update(cx, |shell, cx| {
                let cancelled = shell
                    .updates
                    .busy
                    .take()
                    .is_some_and(|busy| busy.cancel.load(Ordering::Relaxed));
                match result {
                    Ok(Outcome::Saved(path)) => {
                        shell.updates.saved = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned());
                        if !cancelled {
                            shell.updates.error = open::start(open::Task::Show(path), cx).err();
                        }
                    }
                    _ if cancelled => {}
                    Ok(Outcome::Checked(source, status)) => {
                        shell.updates.checked = Some((source, status))
                    }
                    Err(message) => shell.updates.error = Some(message),
                }
                cx.notify();
            });
        });
        self.updates.busy = Some(Busy {
            downloading,
            cancel,
            _task: task,
        });
        cx.notify();
    }

    #[cfg(test)]
    fn diagnostic_text(&self) -> String {
        self.diagnostic_report().text()
    }

    fn save_diagnostics(&mut self, report: crate::diagnostics::Report, cx: &mut Context<Self>) {
        self.updates.diagnostic_status = None;
        let folder = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let result = cx.prompt_for_new_path(&folder, Some("globe-diagnostics.json"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = result.await else {
                return;
            };
            let saved = cx.background_spawn(async move { report.save(&path) }).await;
            let _ = this.update(cx, |shell, cx| {
                shell.updates.diagnostic_status = Some(match saved {
                    Ok(()) => "Saved diagnostics on this computer.",
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        "That file already exists. Choose a new name."
                    }
                    Err(_) => "Couldn’t save diagnostics. Choose a writable folder.",
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn updates_panel(&self, cx: &mut Context<Self>) -> Div {
        let updates = &self.updates;
        let mut actions = row()
            .child(
                button("update-public", "Check for updates")
                    .main()
                    .when(updates.busy.is_some(), |b| {
                        b.off("Another request is running.")
                    })
                    .acts_on(Fixed)
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.request_update(Request::Check(Source::Public), cx);
                    })),
            )
            .child(
                button("update-private", "Use GitHub CLI")
                    .tip("Check using your existing GitHub CLI sign-in.")
                    .when(updates.busy.is_some(), |b| {
                        b.off("Another request is running.")
                    })
                    .acts_on(Fixed)
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.request_update(Request::Check(Source::GitHubCli), cx);
                    })),
            );
        let mut status = column();
        if let Some(busy) = &updates.busy {
            let stopping = busy.cancel.load(Ordering::Relaxed);
            let label = if stopping {
                "Cancelling…"
            } else if busy.downloading {
                "Downloading and checking the SHA-256 digest…"
            } else {
                "Checking GitHub Releases…"
            };
            actions = actions.child(
                button("update-cancel", "Cancel")
                    .quiet()
                    .when(stopping, |b| b.off("Cancelling…"))
                    .acts_on(Fixed)
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(job) = &s.updates.busy {
                            job.cancel.store(true, Ordering::Relaxed);
                            cx.notify();
                        }
                    })),
            );
            status = status.child(note(label));
        } else if let Some(file) = &updates.saved {
            status = status.child(
                note(format!("Verified and saved to Downloads · {file}")).text_color(ui::GOOD),
            );
        } else if let Some((source, checked)) = &updates.checked {
            match checked {
                Check::Current(version) => {
                    status = status.child(
                        note(format!(
                            "No newer stable release found. Latest published version {version}."
                        ))
                        .text_color(ui::GOOD),
                    );
                }
                Check::New { version, archive } => {
                    status = status.child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Globe ADE {version} is available")),
                    );
                    match archive {
                        Ok(archive) => {
                            let size = archive.size as f64 / 1_048_576.;
                            let archive = archive.clone();
                            let source = *source;
                            status = status
                                .child(note(format!("{} · {size:.1} MiB", archive.name)))
                                .child(
                                    row().child(
                                        button("update-download", "Download & reveal")
                                            .main()
                                            .acts_on((archive.name.clone(), archive.id.to_string()))
                                            .on_click(cx.listener(move |s, _, _, cx| {
                                                s.request_update(
                                                    Request::Download(source, archive.clone()),
                                                    cx,
                                                );
                                            })),
                                    ),
                                );
                        }
                        Err(message) => {
                            status = status.child(note(*message).text_color(ui::WARNING))
                        }
                    }
                }
            }
        }
        let report = self.diagnostic_report();
        let text = report.text();
        let copied = updates.copied.as_ref() == Some(&text);
        let diagnostics = column().bg(ui::RAISED).rounded(px(12.)).p(px(16.))
            .child(row().justify_between()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Diagnostics"))
                .child(row()
                    .child(button("save-diagnostics","Save JSON…").small()
                        .acts_on(text.clone())
                        .on_click(cx.listener(move |shell, _: &String, _, cx|shell.save_diagnostics(report.clone(),cx))))
                    .child(button("copy-diagnostics", if copied { "Copied" } else { "Copy diagnostics" }).small()
                    .acts_on(text.clone()).on_click(cx.listener(|shell, report: &String, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(report.clone()));
                        shell.updates.copied = Some(report.clone());
                        cx.notify();
                    })))))
            .child(note(text).text_color(ui::STRONG))
            .children(updates.diagnostic_status.map(note))
            .child(note("Only the details shown here are saved or copied. Your prompts, file paths, credentials and logs stay private."))
            .child(row()
                .child(button("triage-issue", "Triage an issue").small().acts_on(Fixed)
                    .on_click(cx.listener(|shell, _, window, cx| shell.triage(window, cx))))
                .child(note("Review a draft in a local scratch thread before sending it.")));
        column().gap(px(18.))
            .child(column().bg(ui::RAISED).rounded(px(12.)).p(px(16.))
                .child(row().justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Globe ADE {VERSION}")))
                    .child(note(Platform::current().label())))
                .child(note(format!("Checks stable releases from {REPOSITORY}. For private access, use your existing GitHub CLI sign-in.")))
                .child(actions)
                .child(status)
                .when_some(updates.error.as_ref(), |d, message| d.child(note(message.clone()).text_color(ui::DANGER)))
                .child(note("Downloads are checked against the SHA-256 digest published by GitHub. Globe never installs or replaces the app for you."))
                .child(row().child(button("view-globe-releases", "View releases on GitHub ↗").quiet().small()
                    .acts_on(Fixed).on_click(|_, _, cx| cx.open_url(&format!("https://github.com/{REPOSITORY}/releases"))))))
            .child(diagnostics)
    }
}

fn column() -> Div {
    div().flex().flex_col().w_full().gap(px(10.))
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
    use crate::shell::{
        Panel,
        tests::{click, setup},
    };
    use gpui::{TestAppContext, px, size};

    #[gpui::test]
    fn saved_diagnostics_match_the_reviewed_fields_and_preserve_existing_files(
        cx: &mut TestAppContext,
    ) {
        let profile = tempfile::tempdir().unwrap();
        let destination = profile.path().join("diagnostics.json");
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1100.), px(860.)));
        w.update(|window, cx| shell.update(cx, |s, cx| s.open_panel(Panel::Updates, window, cx)));
        w.run_until_parked();
        let save = |w: &mut gpui::VisualTestContext| {
            click(w, "save-diagnostics");
            w.simulate_new_path_selection(|_| Some(destination.clone()));
            w.run_until_parked();
        };
        let expected = shell.read_with(w, |s, _| {
            serde_json::to_value(s.diagnostic_report()).unwrap()
        });
        save(w);
        let actual: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&destination).unwrap()).unwrap();
        assert_eq!(actual, expected);
        std::fs::write(&destination, "keep this").unwrap();
        save(w);
        assert_eq!(std::fs::read_to_string(destination).unwrap(), "keep this");
    }

    #[gpui::test]
    fn opening_updates_and_copying_diagnostics_make_no_release_request(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1100.), px(860.)));
        w.update(|window, cx| shell.update(cx, |s, cx| s.open_panel(Panel::Updates, window, cx)));
        w.run_until_parked();
        assert!(w.debug_bounds("update-public").is_some());
        assert!(w.debug_bounds("update-private").is_some());
        assert!(w.debug_bounds("update-download").is_none());
        click(w, "copy-diagnostics");
        w.run_until_parked();
        let copied = w
            .read_from_clipboard()
            .expect("diagnostics")
            .text()
            .expect("text");
        assert!(copied.contains(env!("CARGO_PKG_VERSION")));
        assert!(copied.contains("Local host"));
        assert!(!copied.contains('/'));
        w.read(|cx| {
            let shell = shell.read(cx);
            assert_eq!(copied, shell.diagnostic_text());
            assert!(shell.updates.busy.is_none());
            assert!(shell.updates.checked.is_none());
            assert!(shell.updates.error.is_none());
        });
    }
}
