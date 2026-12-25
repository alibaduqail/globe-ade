//! The space shares saved settings. Each thread keeps its own draft and process.
use crate::{
    press::Serial,
    runner::Runner,
    ui::{self, Button, button},
};
use globe_core::git::Workspace;
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment {
    pub setup: String,
    pub build: String,
    pub launch: String,
    pub variables: String,
}

impl Environment {
    pub fn variables(&self) -> Result<Vec<(String, String)>, String> {
        let mut seen = HashSet::new();
        let mut pairs = Vec::new();
        for (i, line) in self.variables.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let number = i + 1;
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!("Line {number} needs KEY=VALUE."));
            };
            if key.is_empty()
                || !key.bytes().enumerate().all(|(i, b)| {
                    b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
                })
            {
                return Err(format!("Invalid variable name on line {number}."));
            }
            if value.contains('\0') {
                return Err(format!("Remove the null character on line {number}."));
            }
            if !seen.insert(key) {
                return Err(format!("Duplicate variable name on line {number}."));
            }
            pairs.push((key.to_owned(), value.to_owned()));
        }
        Ok(pairs)
    }
}

pub(crate) struct RunPanel {
    workspace: Workspace,
    settings: Entity<Environment>,
    revision: usize,
    base: Environment,
    commands: [Entity<InputState>; 3],
    variables: Entity<TextareaState>,
    runner: Entity<Runner>,
}

impl RunPanel {
    pub fn new(
        workspace: Workspace,
        settings: Entity<Environment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let base = settings.read(cx).clone();
        let commands = [&base.setup, &base.build, &base.launch].map(|text| {
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Shell command")
                    .default_value(text.clone())
            });
            cx.subscribe(&field, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.revision += 1;
                    cx.notify();
                }
            })
            .detach();
            field
        });
        let variables = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("KEY=VALUE, one per line")
                .default_value(base.variables.clone())
        });
        cx.subscribe(&variables, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.revision += 1;
                cx.notify();
            }
        })
        .detach();

        cx.observe_in(&settings, window, |this, settings, window, cx| {
            this.revision += 1;
            if this.base != *settings.read(cx) && this.draft(cx) == this.base {
                this.reload(window, cx);
            }
            cx.notify();
        })
        .detach();
        let runner = cx.new(Runner::new);
        cx.observe(&runner, |_, runner, cx| {
            if !runner.read(cx).busy() {
                cx.notify();
            }
        })
        .detach();

        Self {
            workspace,
            settings,
            revision: 0,
            base,
            commands,
            variables,
            runner,
        }
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.commands[0].focus_handle(cx)
    }

    fn draft(&self, cx: &App) -> Environment {
        let [setup, build, launch] = &self.commands;
        Environment {
            setup: setup.read(cx).value().to_string(),
            build: build.read(cx).value().to_string(),
            launch: launch.read(cx).value().to_string(),
            variables: self.variables.read(cx).value().to_string(),
        }
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.base = self.settings.read(cx).clone();
        let values = [&self.base.setup, &self.base.build, &self.base.launch];
        for (field, value) in self.commands.iter().zip(values) {
            field.update(cx, |field, cx| field.set_value(value.clone(), window, cx));
        }
        self.variables.update(cx, |field, cx| {
            field.set_value(self.base.variables.clone(), window, cx)
        });
        cx.notify();
    }

    fn act(
        &self,
        button: Button,
        cx: &Context<Self>,
        act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        // Draft edits and shared saves invalidate both a held press and its pre-redraw listener.
        let act = cx.listener(move |this, revision, window, cx| {
            if Serial(this.revision) == *revision {
                act(this, window, cx);
            }
        });
        button.acts_on(Serial(self.revision)).on_click(act)
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let draft = self.draft(cx);
        if draft.variables().is_err() {
            return;
        }
        self.base = draft.clone();
        self.settings.update(cx, |settings, cx| {
            *settings = draft;
            cx.notify();
        });
    }

    /// Saves the commands, so that one worth running is still there tomorrow.
    /// Overrides can hold a key, so only Save writes them to disk. What another
    /// thread saved meanwhile stays, and Reload or Overwrite decides.
    fn keep_commands(&mut self, cx: &mut Context<Self>) {
        let saved = self.settings.read(cx).clone();
        let kept = Environment {
            variables: saved.variables.clone(),
            ..self.draft(cx)
        };
        if self.base == saved && kept != saved {
            self.base = kept.clone();
            self.settings.update(cx, |settings, cx| {
                *settings = kept;
                cx.notify();
            });
        }
    }

    fn run(&mut self, index: usize, cx: &mut Context<Self>) {
        let command = self.commands[index].read(cx).value();
        if command.trim().is_empty() || self.runner.read(cx).busy() {
            return;
        }
        if let Ok(variables) = self.draft(cx).variables() {
            self.keep_commands(cx);
            self.runner.update(cx, |runner, cx| {
                runner.run(self.workspace.clone(), command.to_string(), variables, cx);
            });
            cx.notify();
        }
    }
}

/// Why nothing can be run or saved while an override can't be read.
const FIX: &str = "Correct the environment overrides first";

impl Render for RunPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draft = self.draft(cx);
        let error = draft.variables().err();
        let busy = self.runner.read(cx).busy();
        let saved = self.settings.read(cx);
        let dirty = draft != *saved;
        let conflict = dirty && self.base != *saved;
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child("Space commands"),
            )
            .child(div().flex_1())
            .when(conflict, |row| {
                row.child(self.act(button("run-reload", "Reload").small(), cx, Self::reload))
            })
            .child(
                self.act(
                    button("run-save", if conflict { "Overwrite" } else { "Save" })
                        .small()
                        .main()
                        .when(!dirty, |save| save.off("Nothing to save"))
                        .when(error.is_some(), |save| save.off(FIX)),
                    cx,
                    |this, _, cx| this.save(cx),
                ),
            );

        let mut form = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(8.))
            .child(header)
            .child(
                div()
                    .truncate()
                    .text_ellipsis_middle()
                    .text_color(ui::MUTED)
                    .child(format!("Run in {}", self.workspace.path().display())),
            )
            .when(conflict, |s| {
                s.child(
                    div()
                        .text_color(ui::WARNING)
                        .child("Another thread saved changes. Reload discards your edits."),
                )
            });
        for (index, (label, id, command)) in [
            ("Setup", "run-setup", &draft.setup),
            ("Build", "run-build", &draft.build),
            ("Launch", "run-launch", &draft.launch),
        ]
        .into_iter()
        .enumerate()
        {
            form = form.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().w(px(60.)).child(label))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(move || format!("{id}-input"))
                            .child(
                                Input::new(&self.commands[index])
                                    .aria_label(format!("{label} command")),
                            ),
                    )
                    .child(
                        self.act(
                            button(id, "Run")
                                .small()
                                .name(format!("Run {label}"))
                                .when(command.trim().is_empty(), |run| {
                                    run.off("Type a command first")
                                })
                                .when(error.is_some(), |run| run.off(FIX))
                                .when(busy, |run| run.off("Stop the running command first")),
                            cx,
                            move |this, _, cx| this.run(index, cx),
                        ),
                    ),
            );
        }
        form = form
            .child(
                div()
                    .text_color(ui::MUTED)
                    .child("Environment overrides · Saved locally as plain text"),
            )
            .child(
                div().debug_selector(|| "run-variables".into()).child(
                    Textarea::new(&self.variables)
                        .h(px(62.))
                        .aria_label("Environment overrides"),
                ),
            )
            .when_some(error, |s, error| {
                s.child(
                    div()
                        .debug_selector(|| "run-error".into())
                        .text_color(ui::DANGER)
                        .child(error),
                )
            });

        div()
            .debug_selector(|| "run-panel".into())
            .size_full()
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(12.))
            .overflow_hidden()
            .text_size(px(13.))
            .text_color(ui::TEXT)
            .child(form)
            .child(self.runner.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{Environment, RunPanel, Workspace};
    use gpui::{
        AppContext, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size,
    };
    use gpui_component::Root;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn overrides_keep_literal_values_and_report_bad_lines_without_echoing_them() {
        let mut env = Environment {
            variables: "\n_FOO2=  $HOME=a  \r\nEMPTY=\n".into(),
            ..Environment::default()
        };
        assert_eq!(
            env.variables().unwrap(),
            [
                ("_FOO2".into(), "  $HOME=a  ".into()),
                ("EMPTY".into(), String::new())
            ]
        );
        for invalid in [
            "secret",
            "=secret",
            "1X=secret",
            "A-B=secret",
            "A=secret",
            "N=\0secret",
        ] {
            env.variables = format!("A=1\n\n{invalid}");
            let error = env.variables().unwrap_err();
            assert!(error.contains('3') && !error.contains("secret"), "{error}");
        }
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let point = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"))
            .center();
        assert!(cx.debug_bounds("run-panel").unwrap().contains(&point));
        cx.simulate_click(point, Modifiers::default());
        cx.run_until_parked();
    }

    fn open(
        cx: &mut TestAppContext,
    ) -> (
        tempfile::TempDir,
        Entity<Environment>,
        &mut VisualTestContext,
    ) {
        cx.update(crate::initialize);
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let settings = cx.new(|_| Environment::default());
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let pane = cx.new(|cx| {
                RunPanel::new(
                    Workspace::Project(dir.path().to_owned()),
                    settings.clone(),
                    window,
                    cx,
                )
            });
            pane.read(cx).focus_handle(cx).focus(window, cx);
            Root::new(pane, window, cx)
        });
        cx.simulate_resize(size(px(430.), px(450.)));
        cx.run_until_parked();
        (dir, settings, cx)
    }

    fn replace_during_click(
        cx: &mut VisualTestContext,
        button: &'static str,
        change: impl FnOnce(&mut VisualTestContext),
    ) {
        let point = cx.debug_bounds(button).unwrap().center();
        cx.simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
        change(cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds(button).unwrap().contains(&point));
        cx.simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn held_run_does_not_start_a_replacement_command(cx: &mut TestAppContext) {
        let (_dir, settings, cx) = open(cx);
        cx.simulate_input("echo setup");
        click(cx, "run-save");
        replace_during_click(cx, "run-setup", |cx| {
            settings.update(cx, |s, cx| {
                s.setup = "sleep 10".into();
                cx.notify();
            });
        });
        assert!(cx.debug_bounds("run-stop").is_none());
        click(cx, "run-setup");
        assert!(cx.debug_bounds("run-stop").is_some());
        click(cx, "run-stop");
    }

    #[gpui::test]
    fn held_run_does_not_start_with_edited_variables(cx: &mut TestAppContext) {
        let (_dir, settings, cx) = open(cx);
        cx.simulate_input("sleep 10");
        click(cx, "run-save");
        replace_during_click(cx, "run-setup", |cx| {
            settings.update(cx, |s, cx| {
                s.variables = "PORT=5678".into();
                cx.notify();
            });
        });
        assert!(cx.debug_bounds("run-stop").is_none());
    }

    #[gpui::test]
    fn held_run_does_not_start_an_edited_draft(cx: &mut TestAppContext) {
        let (_dir, settings, cx) = open(cx);
        cx.simulate_input("sleep 1");
        replace_during_click(cx, "run-setup", |cx| {
            cx.simulate_input("0");
            let point = cx.debug_bounds("run-setup").unwrap().center();
            cx.simulate_mouse_move(point, Some(MouseButton::Left), Modifiers::default());
        });
        assert!(cx.debug_bounds("run-stop").is_none());
        click(cx, "run-save");
        assert_eq!(settings.read_with(cx, |s, _| s.setup.clone()), "sleep 10");
    }

    #[gpui::test]
    fn held_save_does_not_overwrite_another_threads_changes(cx: &mut TestAppContext) {
        let (_dir, settings, cx) = open(cx);
        cx.simulate_input("echo setup");
        for command in ["echo second", "echo third"] {
            replace_during_click(cx, "run-save", |cx| {
                settings.update(cx, |s, cx| {
                    s.setup = command.into();
                    cx.notify();
                });
            });
            assert_eq!(settings.read_with(cx, |s, _| s.setup.clone()), command);
            assert!(cx.debug_bounds("run-reload").is_some());
        }
        click(cx, "run-save");
        assert_eq!(settings.read_with(cx, |s, _| s.setup.clone()), "echo setup");
    }

    #[gpui::test]
    fn running_a_command_saves_it_but_not_the_overrides(cx: &mut TestAppContext) {
        let (_dir, settings, cx) = open(cx);
        cx.simulate_input("sleep 10");
        click(cx, "run-variables");
        cx.simulate_input("API_KEY=secret");
        click(cx, "run-setup");
        assert!(cx.debug_bounds("run-stop").is_some());
        let commands = Environment {
            setup: "sleep 10".into(),
            ..Environment::default()
        };
        assert_eq!(settings.read_with(cx, |s, _| s.clone()), commands);
        click(cx, "run-stop");
        // The overrides are still in the form, and Save keeps them.
        click(cx, "run-save");
        assert_eq!(
            settings.read_with(cx, |s, _| s.variables.clone()),
            "API_KEY=secret"
        );
    }

    #[gpui::test]
    fn running_a_command_leaves_what_another_thread_saved(cx: &mut TestAppContext) {
        let (_dir, settings, cx) = open(cx);
        cx.simulate_input("sleep 1");
        settings.update(cx, |s, cx| {
            s.setup = "echo theirs".into();
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "run-setup");
        assert_eq!(
            settings.read_with(cx, |s, _| s.setup.clone()),
            "echo theirs"
        );
        assert!(cx.debug_bounds("run-reload").is_some());
    }

    #[gpui::test]
    fn saving_starts_nothing_and_a_conflict_waits_for_a_choice(cx: &mut TestAppContext) {
        let (dir, settings, cx) = open(cx);
        cx.simulate_input("echo setup");
        click(cx, "run-build-input");
        cx.simulate_input("echo build");
        click(cx, "run-launch-input");
        cx.simulate_input("echo launch");
        click(cx, "run-variables");
        cx.simulate_input("INVALID");
        assert!(cx.debug_bounds("run-error").is_some());
        click(cx, "run-save");
        assert_eq!(
            settings.read_with(cx, |s, _| s.clone()),
            Environment::default()
        );
        click(cx, "run-variables");
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("PORT=1234");
        click(cx, "run-save");
        assert_eq!(
            settings.read_with(cx, |s, _| s.clone()),
            Environment {
                setup: "echo setup".into(),
                build: "echo build".into(),
                launch: "echo launch".into(),
                variables: "PORT=1234".into(),
            }
        );

        settings.update(cx, |s, cx| {
            s.build = r#"printf '%s' "$PORT" > result"#.into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("run-reload").is_none());
        click(cx, "run-variables");
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("PORT=5678");
        settings.update(cx, |s, cx| {
            s.variables = "PORT=9999".into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("run-reload").is_some());
        let result = dir.path().join("result");
        assert!(!result.exists());
        click(cx, "run-build");
        let deadline = Instant::now() + Duration::from_secs(10);
        while fs::read_to_string(&result).as_deref().ok() != Some("5678") {
            assert!(
                Instant::now() < deadline,
                "expected the new command with draft overrides"
            );
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(10));
            cx.run_until_parked();
        }
        assert_eq!(
            settings.read_with(cx, |s, _| s.variables.clone()),
            "PORT=9999"
        );
        click(cx, "run-reload");
        assert!(cx.debug_bounds("run-reload").is_none());
    }
}
