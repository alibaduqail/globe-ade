//! Manual project actions from packages/contracts/src/t3ProjectFile.ts.
//! The project supplies data, never startup instructions. A press runs the
//! displayed snapshot, even if the checkout changes its t3.json meanwhile.
use super::project_config::{Script, ScriptIcon, actions, preview_allowed, read};
use super::{End, Note, RunPanel, Runner};
use crate::{
    glyph,
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_core::{git::Workspace, readable::visible};
use gpui::{prelude::*, *};
impl crate::press::Subject for Script {}

fn declarations(script: &Script, approved: bool) -> String {
    let mut flags = Vec::new();
    if script.run_on_worktree_create {
        flags.push(if script.asynchronous {
            "worktree setup in background"
        } else {
            "worktree setup before the first turn"
        });
    }
    if script.stop_on_settle {
        flags.push("stop on settle");
    }
    if script.run_on_settle {
        flags.push("run on settle");
    }
    if flags.is_empty() {
        return String::new();
    }
    let how = if approved {
        "Approved"
    } else if script.automatic() {
        "Automatic runs off"
    } else {
        "Manual"
    };
    format!("{how} · {}", flags.join(" · "))
}

#[derive(Default)]
pub(super) struct Actions {
    pub(super) visible: bool,
    target: Option<Workspace>,
    result: Option<Result<Vec<Script>, &'static str>>,
    chosen: Option<Script>,
    shortcut: Option<crate::shell::ScriptGuard>,
    runner: Option<Entity<Runner>>,
    failed: bool,
}

impl Actions {
    pub(super) fn busy(&self, cx: &App) -> bool {
        self.runner.as_ref().is_some_and(|r| r.read(cx).busy())
    }

    pub(super) fn stops_on_settle(&self) -> bool {
        self.chosen.as_ref().is_some_and(|s| s.stop_on_settle)
    }

    pub(super) fn note(&self, cx: &App) -> Option<Note> {
        let name = visible(&self.chosen.as_ref()?.name);
        if self.busy(cx) {
            Some(Note::Running(format!("{name} running")))
        } else if self.failed {
            Some(Note::Failed(format!("{name} failed")))
        } else {
            None
        }
    }

    pub(super) fn output_focused(&self, window: &Window, cx: &App) -> bool {
        self.visible
            && self.runner.as_ref().is_some_and(|r| {
                let runner = r.read(cx);
                runner.busy()
                    && runner
                        .output()
                        .is_some_and(|output| output.read(cx).focus_handle().is_focused(window))
            })
    }
}

impl RunPanel {
    pub fn stop_on_settle(&mut self, cx: &mut Context<Self>) {
        if self.actions.stops_on_settle()
            && let Some(runner) = &self.actions.runner
        {
            runner.update(cx, |r, cx| r.stop(cx));
        }
    }

    pub(crate) fn runs_in(&self, path: &std::path::Path) -> bool {
        self.actions.target.as_ref().is_some_and(|target| {
            matches!(target, Workspace::Repository(_)) && target.path() == path
        })
    }

    pub(crate) fn clear_repository_actions(&mut self, cx: &mut Context<Self>) {
        self.revision = self.revision.wrapping_add(1);
        self.script_read = None;
        self.actions = Actions::default();
        cx.notify();
    }

    pub(crate) fn show_actions(
        &mut self,
        workspace: Workspace,
        review: Option<(Script, crate::shell::ScriptGuard)>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if let Some((script, guard)) = review {
            if self.actions.busy(cx) {
                return Err("Stop the running script in Run before choosing another action.");
            }
            if self.workspace != workspace || !self.settings.read(cx).actions.contains(&script) {
                return Err(
                    "The project action changed. Review the current action in Repositories.",
                );
            }
            self.script_read = None;
            self.actions = Actions {
                chosen: Some(script),
                shortcut: Some(guard),
                ..Actions::default()
            };
        } else if self.actions.busy(cx) {
            if self.action_target() != &workspace {
                return Err("Stop the running script in Run before switching repositories.");
            }
        } else {
            self.actions = Actions {
                target: Some(workspace),
                ..Actions::default()
            };
        }
        self.open_scripts(cx);
        Ok(())
    }

    fn action_target(&self) -> &Workspace {
        self.actions.target.as_ref().unwrap_or(&self.workspace)
    }

    fn open_scripts(&mut self, cx: &mut Context<Self>) {
        self.show_lifecycle = false;
        self.revision = self.revision.wrapping_add(1);
        self.actions.visible = true;
        if !self.actions.busy(cx) && self.actions.chosen.is_none() {
            let project = self.project().unwrap_or_else(|| self.workspace.path());
            let read = cx.background_spawn(async move { read(&project).map(|file| file.scripts) });
            self.actions.result = None;
            self.script_read = Some(cx.spawn(async move |this, cx| {
                let result = read.await;
                let _ = this.update(cx, |panel, cx| {
                    panel.actions.result = Some(result);
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    pub(super) fn project_button(&self, cx: &Context<Self>) -> ui::Button {
        button("t3-scripts", "Actions")
            .small()
            .quiet()
            .tip("Local actions and scripts from t3.json")
            .acts_on(Fixed)
            .on_click(cx.listener(|s, _, w, cx| {
                s.open_scripts(cx);
                s.action_focus.focus(w, cx);
            }))
    }

    fn run_script(&mut self, script: &Script, cx: &mut Context<Self>) {
        if !self.actions.visible
            || self.actions.chosen.as_ref() != Some(script)
            || self.actions.busy(cx)
            || self
                .actions
                .shortcut
                .as_ref()
                .is_some_and(|guard| !guard.current(script, self.action_target(), cx))
        {
            return;
        }
        let draft = self.draft(cx);
        let Ok(mut vars) = (match &self.workspace {
            Workspace::Worktree(target) => {
                globe_core::runtime::repositories::actions::worktree_variables(
                    target,
                    &draft.variables,
                )
            }
            _ => draft.variables(),
        }) else {
            return;
        };
        let root = self.project().unwrap_or_else(|| self.workspace.path());
        vars.retain(|(k, _)| k != "T3_PROJECT_ROOT" && k != "GLOBE_PROJECT");
        for key in ["T3_PROJECT_ROOT", "GLOBE_PROJECT"] {
            vars.push((key.to_owned(), root.to_string_lossy().into_owned()));
        }
        let runner = cx.new(Runner::new);
        cx.observe(&runner, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&runner, |s, _, end: &End, cx| {
            s.actions.failed = *end == End::Failed;
            cx.notify();
        })
        .detach();
        self.actions.failed = false;
        runner.update(cx, |r, cx| {
            r.run(
                self.action_target().clone(),
                script.command.clone(),
                vars,
                cx,
            )
        });
        self.actions.runner = Some(runner);
        cx.notify();
    }

    pub(super) fn action_view(&self, cx: &mut Context<Self>) -> Div {
        let busy = self.actions.busy(cx);
        let ready = self.draft(cx).variables().is_ok();
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_shrink_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Project actions"),
            )
            .child(
                button("custom-commands", "My commands")
                    .small()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.actions.visible = false;
                        s.focus_handle(cx).focus(w, cx);
                        cx.notify();
                    })),
            );
        let pane = div()
            .track_focus(&self.action_focus)
            .debug_selector(|| "run-panel".into())
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .p(px(16.))
            .gap(px(12.))
            .text_color(ui::TEXT)
            .child(head)
            .children(self.lifecycle_button(cx));
        let path = self.action_target().path();
        let pane = pane.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_middle()
                        .text_color(ui::MUTED)
                        .child(format!("Run in {}", visible(&ui::path(&path)))),
                )
                .child(
                    button("script-repository", "Change…")
                        .small()
                        .quiet()
                        .when(busy, |b| b.off("Stop the running script first"))
                        .acts_on(Fixed)
                        .on_click(|_, w, cx| {
                            w.dispatch_action(Box::new(crate::shell::OpenRepositories), cx)
                        }),
                ),
        );
        let Some(script) = &self.actions.chosen else {
            let Some(shared) = &self.actions.result else {
                return pane.child("Reading t3.json…");
            };
            let local = &self.settings.read(cx).actions;
            let (pane, shared): (_, &[Script]) = match shared {
                Ok(items) => (pane, items),
                Err(reason) => (pane.child(div().text_color(ui::DANGER).child(*reason)), &[]),
            };
            if local.is_empty() && shared.is_empty() {
                return pane
                    .child("No actions yet. Add one in Repositories or in the project’s t3.json.");
            }
            return pane.child(
                div()
                    .id("t3-script-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .mb(px(12.))
                            .text_color(ui::MUTED)
                            .child("Choose a script to review its command before you run it."),
                    )
                    .children(actions(local, shared).enumerate().map(|(i, item)| {
                        let name = visible(&item.name).into_owned();
                        button(("t3-script", i), name.clone())
                            .w_full()
                            .quiet()
                            .justify_start()
                            .child(
                                match item.icon {
                                    ScriptIcon::Play => glyph::TERMINAL,
                                    ScriptIcon::Test => glyph::CHECK,
                                    ScriptIcon::Lint => glyph::REVIEWS,
                                    ScriptIcon::Configure => glyph::SETTINGS,
                                    ScriptIcon::Build => glyph::TOOL,
                                    ScriptIcon::Debug => glyph::SEARCH,
                                }
                                .draw(px(15.), ui::MUTED),
                            )
                            .child(div().min_w_0().flex_1().truncate().child(name))
                            .child(
                                div()
                                    .text_color(ui::MUTED)
                                    .text_size(px(11.))
                                    .child(if i < local.len() { "Local" } else { "t3.json" }),
                            )
                            .child(glyph::CLOSED.draw(px(15.), ui::FAINT))
                            .acts_on(item.clone())
                            .on_click(cx.listener(|s, item: &Script, _, cx| {
                                if !s.actions.visible
                                    || s.actions.busy(cx)
                                    || s.actions.chosen.is_some()
                                {
                                    return;
                                }
                                s.actions.chosen = Some(item.clone());
                                s.actions.runner = None;
                                s.actions.failed = false;
                                cx.notify();
                            }))
                    })),
            );
        };
        let controls = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .flex_shrink_0()
            .child(
                button("script-list", "All scripts")
                    .small()
                    .quiet()
                    .when(busy, |b| b.off("Stop the running script first"))
                    .acts_on(Fixed)
                    .on_click(cx.listener(|s, _, _, cx| {
                        if !s.actions.busy(cx) {
                            s.actions.chosen = None;
                            s.actions.shortcut = None;
                            s.actions.runner = None;
                            s.open_scripts(cx);
                        }
                    })),
            )
            .child(if busy {
                button("script-stop", "Stop")
                    .small()
                    .danger()
                    .acts_on(self.actions.runner.as_ref().map(Entity::entity_id))
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(r) = &s.actions.runner {
                            r.update(cx, |r, cx| r.stop(cx));
                        }
                    }))
            } else if self.actions.shortcut.is_some()
                && !self.settings.read(cx).actions.contains(script)
            {
                button("script-outdated", "Action changed")
                    .small()
                    .off("Reopen the action to review its current command")
            } else {
                button("script-run", "Run script")
                    .small()
                    .main()
                    .when(!ready, |b| b.off(super::FIX))
                    .acts_on((script.clone(), Serial(self.revision)))
                    .on_click(cx.listener(|s, (snapshot, rev), _, cx| {
                        if *rev == Serial(s.revision) {
                            s.run_script(snapshot, cx);
                        }
                    }))
            });
        pane.child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(visible(&script.name).into_owned()),
        )
        .child(
            div()
                .id("t3-command")
                .max_h(relative(0.33))
                .overflow_y_scroll()
                .p(px(12.))
                .rounded(px(8.))
                .bg(ui::SUNKEN)
                .font_family(ui::code(cx))
                .whitespace_normal()
                .child(visible(&script.command).into_owned()),
        )
        .map(|pane| {
            let approved = self
                .settings
                .read(cx)
                .automatic
                .iter()
                .any(|a| a.script() == script);
            let note = declarations(script, approved);
            pane.when(!note.is_empty(), |p| {
                p.child(div().text_size(px(12.)).text_color(ui::MUTED).child(note))
            })
        })
        .when_some(script.preview_url.as_ref(), |pane, url| {
            let allowed = preview_allowed(url);
            pane.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(ui::MUTED)
                            .child(visible(url).into_owned()),
                    )
                    .child(
                        button("script-preview", "Open preview")
                            .small()
                            .quiet()
                            .when(!allowed, |b| b.off("Use a visible HTTP or HTTPS address"))
                            .acts_on(url.clone())
                            .on_click(|url, _w, cx| {
                                if preview_allowed(url) {
                                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                                    _w.dispatch_action(
                                        Box::new(crate::shell::PreviewAddress(url.clone())),
                                        cx,
                                    );
                                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                                    cx.open_url(url);
                                }
                            }),
                    )
                    .when(cfg!(target_os = "linux"), |row| {
                        row.flex_wrap().child(
                            button("script-open-external", "Open externally")
                                .small()
                                .quiet()
                                .when(!allowed, |b| b.off("Use a visible HTTP or HTTPS address"))
                                .acts_on(url.clone())
                                .on_click(|url, _, cx| {
                                    if preview_allowed(url) {
                                        cx.open_url(url);
                                    }
                                }),
                        )
                    }),
            )
        })
        .child(controls)
        .when_some(self.actions.runner.clone(), |pane, runner| {
            pane.child(div().flex_1().min_h_0().child(runner))
        })
    }
}
