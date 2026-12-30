//! The space shares saved settings. Each thread keeps its own draft and process.
mod lifecycle;
mod project_actions;
pub(crate) use lifecycle::Lifecycle;
pub(crate) mod project_config;
pub(crate) use project_config::inherited_workspace;

use crate::{
    press::{Fixed, Serial},
    runner::{End, Runner},
    ui::{self, Button, button},
};
use globe_core::git::Workspace;
use gpui::{prelude::*, *};
use gpui_component::input::{
    IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment {
    pub setup: String,
    pub build: String,
    pub launch: String,
    pub variables: String,
    /// Whether Setup runs by itself in each new worktree. Off until the user
    /// turns it on, and it runs what they saved here, never a repository's own.
    pub setup_worktrees: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) actions: Vec<project_config::Script>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) automatic: Vec<globe_core::runtime::repositories::actions::Approval>,
}

impl Environment {
    pub fn variables(&self) -> Result<Vec<(String, String)>, String> {
        globe_core::runtime::repositories::actions::variables(&self.variables)
    }

    /// The overrides without their values, for a screen that others can see.
    fn names(&self) -> String {
        let lines = self
            .variables
            .lines()
            .filter(|line| !line.trim().is_empty());
        let count = match lines.count() {
            0 => return "No environment overrides".into(),
            1 => "1 override".to_owned(),
            n => format!("{n} overrides"),
        };
        match self.variables() {
            Ok(pairs) => {
                let names: Vec<_> = pairs.into_iter().map(|(name, _)| name).collect();
                format!("{count}: {}", names.join(", "))
            }
            // A line that can't be read may be a key without its name.
            Err(_) => count,
        }
    }
}

/// The commands, in the order of their fields: a name, the id of its button,
/// what it is for, and an example.
const COMMANDS: [(&str, &str, &str, &str); 3] = [
    (
        "Setup",
        "run-setup",
        "Gets a new copy of the project ready, once",
        "npm install",
    ),
    (
        "Build",
        "run-build",
        "Builds or tests the project",
        "npm run build",
    ),
    (
        "Launch",
        "run-launch",
        "Starts the project and keeps it running",
        "npm run dev, or python main.py",
    ),
];

/// Copies the project's `.env` into the worktree a command runs in.
const COPY_ENV: &str = "cp \"$GLOBE_PROJECT/.env\" .";

/// What the thread should say about its commands while Run is not on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Note {
    Running(String),
    Failed(String),
    /// Setup would have run by itself, had this thread been on screen then.
    NoSetup,
}

pub(crate) struct RunPanel {
    actions: project_actions::Actions,
    action_focus: FocusHandle,
    lifecycle: Option<Entity<Lifecycle>>,
    show_lifecycle: bool,
    script_read: Option<Task<()>>,
    workspace: Workspace,
    settings: Entity<Environment>,
    revision: usize,
    base: Environment,
    commands: [Entity<InputState>; 3],
    variables: Entity<TextareaState>,
    /// The values of the overrides are on screen.
    editing: bool,
    /// One for each command, so that a server doesn't keep Build waiting.
    runners: [Entity<Runner>; 3],
    /// The command whose output is on screen.
    shown: usize,
    /// The last command that failed while it may have gone unseen.
    failed: Option<usize>,
    /// The project has a `.env` that this worktree lacks.
    lacks_env: bool,
    /// Setup should have run by itself, and now the user has to say when.
    missed: bool,
}

impl RunPanel {
    pub fn new(
        workspace: Workspace,
        settings: Entity<Environment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let base = settings.read(cx).clone();
        let saved = [&base.setup, &base.build, &base.launch];
        let commands = std::array::from_fn(|index| {
            let (_, _, purpose, example) = COMMANDS[index];
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(format!("{purpose}, such as {example}"))
                    .default_value(saved[index].clone())
            });
            cx.subscribe(&field, move |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.revision += 1;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.run(index, cx),
                _ => {}
            })
            .detach();
            field
        });
        let variables = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("KEY=VALUE, one per line")
                .default_value(base.variables.clone())
        });
        cx.subscribe_in(
            &variables,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.revision += 1;
                    cx.notify();
                }
                // Going to another app to copy a value is not the end of editing.
                InputEvent::Blur if window.is_window_active() => this.hide_values(cx),
                _ => {}
            },
        )
        .detach();

        cx.observe_in(&settings, window, |this, settings, window, cx| {
            this.revision += 1;
            // It has no draft, so it can't be in conflict.
            this.base.setup_worktrees = settings.read(cx).setup_worktrees;
            this.base.actions.clone_from(&settings.read(cx).actions);
            this.base.automatic.clone_from(&settings.read(cx).automatic);
            if this.base != *settings.read(cx) && this.draft(cx) == this.base {
                this.reload(window, cx);
            }
            cx.notify();
        })
        .detach();
        let runners = std::array::from_fn(|index| {
            let runner = cx.new(Runner::new);
            cx.observe(&runner, |_, _, cx| cx.notify()).detach();
            cx.subscribe(&runner, move |this, _, end: &End, cx| {
                if *end == End::Failed {
                    this.failed = Some(index);
                }
                this.look_for_env(cx);
            })
            .detach();
            runner
        });

        let this = Self {
            actions: Default::default(),
            action_focus: cx.focus_handle(),
            lifecycle: None,
            show_lifecycle: false,
            script_read: None,
            workspace,
            settings,
            revision: 0,
            base,
            commands,
            variables,
            editing: false,
            runners,
            shown: 0,
            failed: None,
            lacks_env: false,
            missed: false,
        };
        this.look_for_env(cx);
        this
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.actions.visible {
            self.action_focus.clone()
        } else {
            self.commands[0].focus_handle(cx)
        }
    }

    /// Whether keys go to a command that runs.
    pub fn output_focused(&self, window: &Window, cx: &App) -> bool {
        if self.show_lifecycle && self.lifecycle_active(cx) {
            return self
                .lifecycle
                .as_ref()
                .is_some_and(|actions| actions.read(cx).output_focused(window, cx));
        }
        self.actions.output_focused(window, cx)
            || self.runners.iter().any(|runner| {
                let runner = runner.read(cx);
                let output = runner.output().filter(|_| runner.busy());
                output.is_some_and(|output| output.read(cx).focus_handle().is_focused(window))
            })
    }

    pub fn note(&self, cx: &App) -> Option<Note> {
        if let Some(note) = self.actions.note(cx) {
            return Some(note);
        }
        if let Some(index) = self.failed {
            return Some(Note::Failed(format!("{} failed", COMMANDS[index].0)));
        }
        let running: Vec<_> = COMMANDS
            .iter()
            .zip(&self.runners)
            .filter(|(_, runner)| runner.read(cx).busy())
            .map(|((name, ..), _)| *name)
            .collect();
        if !running.is_empty() {
            return Some(Note::Running(format!("{} running", running.join(", "))));
        }
        self.missed.then_some(Note::NoSetup)
    }

    /// Whether a command runs, or the user has not saved what they wrote.
    pub fn in_use(&self, cx: &App) -> bool {
        self.actions.busy(cx) || self.commands_in_use(cx)
    }

    pub fn keeps_open(&self, cx: &App) -> bool {
        (self.actions.busy(cx) && !self.actions.stops_on_settle()) || self.commands_in_use(cx)
    }

    fn commands_in_use(&self, cx: &App) -> bool {
        let runs = self.runners.iter().any(|runner| runner.read(cx).busy());
        runs || self.draft(cx) != *self.settings.read(cx)
    }

    /// The user has seen Run, so a failure is no news any more.
    pub fn seen(&mut self) {
        self.failed = None;
    }

    /// The folder of the project, for a thread that has a worktree.
    fn project(&self) -> Option<PathBuf> {
        match &self.workspace {
            Workspace::Worktree(target) => Some(target.project.clone()),
            Workspace::Project(_) | Workspace::Repository(_) => None,
        }
    }

    fn look_for_env(&self, cx: &mut Context<Self>) {
        let Some(project) = self.project() else {
            return;
        };
        let here = self.workspace.path();
        let look = cx.background_spawn(async move {
            project.join(".env").is_file() && here.is_dir() && !here.join(".env").exists()
        });
        cx.spawn(async move |this, cx| {
            let lacks = look.await;
            let _ = this.update(cx, |this, cx| {
                if this.lacks_env != lacks {
                    this.lacks_env = lacks;
                    this.revision += 1;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn hide_values(&mut self, cx: &mut Context<Self>) {
        self.editing = false;
        cx.notify();
    }

    fn draft(&self, cx: &App) -> Environment {
        let [setup, build, launch] = &self.commands;
        Environment {
            setup: setup.read(cx).value().to_string(),
            build: build.read(cx).value().to_string(),
            launch: launch.read(cx).value().to_string(),
            variables: self.variables.read(cx).value().to_string(),
            setup_worktrees: self.base.setup_worktrees,
            actions: self.base.actions.clone(),
            automatic: self.base.automatic.clone(),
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
        self.hide_values(cx);
    }

    /// Saves the commands, so that one worth running is still there tomorrow.
    /// Overrides can hold a key, and Setup may run by itself in each new worktree,
    /// so only Save writes those to disk. What another thread saved meanwhile
    /// stays, and Reload or Overwrite decides.
    fn keep_commands(&mut self, cx: &mut Context<Self>) {
        let saved = self.settings.read(cx).clone();
        let mut kept = Environment {
            variables: saved.variables.clone(),
            ..self.draft(cx)
        };
        if saved.setup_worktrees {
            kept.setup.clone_from(&saved.setup);
        }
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
        if command.trim().is_empty() || self.runners[index].read(cx).busy() {
            return;
        }
        if let Ok(variables) = self.draft(cx).variables() {
            self.keep_commands(cx);
            self.start(index, command.to_string(), variables, cx);
        }
    }

    /// Runs the saved Setup in a new worktree, if the user asked for that.
    pub fn set_up_worktree(&mut self, cx: &mut Context<Self>) {
        let saved = self.settings.read(cx);
        let command = saved.setup.clone();
        if saved.setup_worktrees
            && !command.trim().is_empty()
            && let Ok(variables) = saved.variables()
        {
            self.start(0, command, variables, cx);
        }
    }

    /// Leaves Setup to the user, when it is too late to run it unseen. The agent may
    /// be at work in the folder.
    pub fn offer_setup(&mut self, cx: &mut Context<Self>) {
        let saved = self.settings.read(cx);
        self.missed = saved.setup_worktrees && !saved.setup.trim().is_empty();
        cx.notify();
    }

    fn start(
        &mut self,
        index: usize,
        command: String,
        variables: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        self.shown = index;
        if self.failed == Some(index) {
            self.failed = None;
        }
        if index == 0 {
            self.missed = false;
        }
        let project = self.project().unwrap_or_else(|| self.workspace.path());
        let project = ("GLOBE_PROJECT".to_owned(), project.display().to_string());
        let variables = std::iter::once(project).chain(variables).collect();
        self.runners[index].update(cx, |runner, cx| {
            runner.run(self.workspace.clone(), command, variables, cx);
        });
        cx.notify();
    }

    fn edit_values(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = true;
        self.variables.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn copy_env_in_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commands[0].update(cx, |field, cx| {
            let setup = field.value();
            let setup = match setup.trim() {
                "" => COPY_ENV.to_owned(),
                rest => format!("{COPY_ENV} && {rest}"),
            };
            field.set_value(setup, window, cx);
        });
        // The field says nothing about a value that was set.
        self.revision += 1;
        cx.notify();
    }

    fn command_row(
        &self,
        index: usize,
        draft: &Environment,
        broken: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let (label, id, purpose, _) = COMMANDS[index];
        let command = [&draft.setup, &draft.build, &draft.launch][index];
        let runner = self.runners[index].read(cx);
        let action = if runner.busy() {
            let (title, name) = if runner.stopping() {
                ("Stop now", format!("Stop {label} without waiting"))
            } else {
                ("Stop", format!("Stop {label}"))
            };
            button(format!("{id}-stop"), title)
                .small()
                .danger()
                .name(name)
                .acts_on(title)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.runners[index].update(cx, |runner, cx| runner.stop(cx));
                }))
        } else {
            self.act(
                button(id, "Run")
                    .small()
                    .name(format!("Run {label}"))
                    .when(command.trim().is_empty(), |run| {
                        run.off("Type a command first")
                    })
                    .when(broken, |run| run.off(FIX)),
                cx,
                move |this, _, cx| this.run(index, cx),
            )
        };
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .id(label)
                    .w(px(50.))
                    .flex_shrink_0()
                    .tooltip(ui::Tip::view(format!("{purpose}.")))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(move || format!("{id}-input"))
                    .child(
                        Input::new(&self.commands[index])
                            .aria_label(format!("{label} command. {purpose}.")),
                    ),
            )
            .child(action)
    }

    fn overrides(&self, draft: &Environment, cx: &mut Context<Self>) -> Div {
        if self.editing {
            return div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_color(ui::MUTED)
                        .child("Environment overrides · Saved on this computer as plain text"),
                )
                .child(
                    div()
                        .debug_selector(|| "run-variables".into())
                        // Tab has no use in these lines, and would be a trap.
                        .capture_action(|_: &IndentInline, window, cx| {
                            cx.stop_propagation();
                            window.focus_next(cx);
                        })
                        .capture_action(|_: &OutdentInline, window, cx| {
                            cx.stop_propagation();
                            window.focus_prev(cx);
                        })
                        .child(
                            Textarea::new(&self.variables)
                                .h(px(62.))
                                .aria_label("Environment overrides"),
                        ),
                );
        }
        let none = draft.variables.trim().is_empty();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .debug_selector(|| "run-names".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(ui::MUTED)
                    .child(draft.names()),
            )
            .child(
                button("run-edit", if none { "Add" } else { "Edit" })
                    .small()
                    .name("Edit environment overrides")
                    .tip("Shows the values")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, window, cx| this.edit_values(window, cx))),
            )
    }

    fn output(&self, cx: &mut Context<Self>) -> Div {
        let used: Vec<_> = (0..COMMANDS.len())
            .filter(|index| self.runners[*index].read(cx).used())
            .collect();
        let pane = div().flex_1().min_h_0().flex().flex_col().gap(px(6.));
        if used.is_empty() {
            return pane.child(
                div()
                    .text_color(ui::MUTED)
                    .child("Press Enter in a field to run it. The output appears here."),
            );
        }
        let tabs = used.iter().map(|index| {
            let index = *index;
            let (label, id, ..) = COMMANDS[index];
            button(format!("{id}-output"), label)
                .small()
                .name(format!("Output of {label}"))
                .selected(self.shown == index)
                .acts_on(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shown = index;
                    cx.notify();
                }))
        });
        let tabs = div().flex().gap(px(4.)).children(tabs);
        pane.when(used.len() > 1, |pane| pane.child(tabs)).child(
            div()
                .flex_1()
                .min_h_0()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    // An ended command has no use for it, and it leads out of Run.
                    if event.keystroke.key == "escape" && !this.runners[this.shown].read(cx).busy()
                    {
                        cx.stop_propagation();
                        this.commands[this.shown].focus_handle(cx).focus(window, cx);
                    }
                }))
                .child(self.runners[self.shown].clone()),
        )
    }
}

/// Why nothing can be run or saved while an override can't be read.
const FIX: &str = "Correct the environment overrides first";

impl Render for RunPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.show_lifecycle && self.lifecycle_active(cx) {
            return self.lifecycle_view(cx);
        }
        let draft = self.draft(cx);
        if self.actions.visible {
            return self.action_view(cx);
        }
        let error = draft.variables().err();
        let saved = self.settings.read(cx);
        let dirty = draft != *saved;
        let conflict = dirty && self.base != *saved;
        let unsaved = saved.setup_worktrees && draft.setup != saved.setup;
        let unsaved = unsaved.then(|| match saved.setup.trim() {
            "" => "New worktrees run nothing until you save this Setup.".to_owned(),
            saved => format!("Until you save this Setup, new worktrees run: {saved}"),
        });
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child("Run commands"),
            )
            .child(div().flex_1())
            .child(self.project_button(cx))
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
            .children(self.lifecycle_button(cx))
            .child(
                div()
                    .truncate()
                    .text_ellipsis_middle()
                    .text_color(ui::MUTED)
                    .child(format!("Run in {}", ui::path(&self.workspace.path()))),
            )
            .when(conflict, |s| {
                s.child(
                    div()
                        .text_color(ui::WARNING)
                        .child("Another thread saved changes. Reload discards your edits."),
                )
            });
        form = form.when(self.missed, |s| {
            s.child(
                div()
                    .debug_selector(|| "run-missed".into())
                    .text_color(ui::WARNING)
                    .child(
                        "Setup hasn’t run in this worktree. Run it when the agent isn’t at work.",
                    ),
            )
        });
        for index in 0..COMMANDS.len() {
            form = form.child(self.command_row(index, &draft, error.is_some(), cx));
        }
        form = form
            .when(self.lacks_env, |s| {
                s.child(
                    div()
                        .debug_selector(|| "run-lacks-env".into())
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().flex_1().min_w_0().text_color(ui::WARNING).child(
                            "This thread’s copy has no .env file, and your project folder has one.",
                        ))
                        .when(!draft.setup.contains(COPY_ENV), |s| {
                            s.child(self.act(
                                button("run-copy-env", "Copy it in Setup").small(),
                                cx,
                                Self::copy_env_in_setup,
                            ))
                        }),
                )
            })
            .child({
                let on = draft.setup_worktrees;
                let name = "Run Setup by itself in each new copy";
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .child(div().flex_1().min_w_0().child(name))
                    .child(
                        ui::switch("run-setup-worktrees", name, on)
                            .acts_on(if on { "turn off" } else { "turn on" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !on {
                                    this.keep_commands(cx);
                                }
                                this.settings.update(cx, |settings, cx| {
                                    settings.setup_worktrees = !on;
                                    cx.notify();
                                });
                            })),
                    )
            })
            .children(unsaved.map(|unsaved| {
                div()
                    .debug_selector(|| "run-setup-unsaved".into())
                    .truncate()
                    .text_color(ui::MUTED)
                    .child(unsaved)
            }))
            .child(self.overrides(&draft, cx))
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
            .child(self.output(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{Environment, RunPanel, Workspace};
    use gpui::{
        AppContext, Entity, Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext,
        VisualTestContext, px, size,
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
        let dir = tempfile::tempdir().unwrap();
        let (settings, cx) = open_in(cx, Workspace::Project(dir.path().to_owned()));
        (dir, settings, cx)
    }

    fn open_in(
        cx: &mut TestAppContext,
        workspace: Workspace,
    ) -> (Entity<Environment>, &mut VisualTestContext) {
        cx.update(crate::initialize);
        cx.executor().allow_parking();
        let settings = cx.new(|_| Environment::default());
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let pane = cx.new(|cx| RunPanel::new(workspace, settings.clone(), window, cx));
            pane.read(cx).focus_handle(cx).focus(window, cx);
            Root::new(pane, window, cx)
        });
        cx.simulate_resize(size(px(430.), px(520.)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (settings, cx)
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
        assert!(cx.debug_bounds("run-setup-stop").is_none());
        click(cx, "run-setup");
        assert!(cx.debug_bounds("run-setup-stop").is_some());
        click(cx, "run-setup-stop");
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
        assert!(cx.debug_bounds("run-setup-stop").is_none());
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
        assert!(cx.debug_bounds("run-setup-stop").is_none());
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
        click(cx, "run-edit");
        cx.simulate_input("API_KEY=secret");
        click(cx, "run-setup");
        assert!(cx.debug_bounds("run-setup-stop").is_some());
        let commands = Environment {
            setup: "sleep 10".into(),
            ..Environment::default()
        };
        assert_eq!(settings.read_with(cx, |s, _| s.clone()), commands);
        click(cx, "run-setup-stop");
        // The overrides are still in the form, and Save keeps them.
        click(cx, "run-save");
        assert_eq!(
            settings.read_with(cx, |s, _| s.variables.clone()),
            "API_KEY=secret"
        );
    }

    #[gpui::test]
    fn trying_another_setup_does_not_change_the_one_that_runs_by_itself(cx: &mut TestAppContext) {
        let (dir, settings, cx) = open(cx);
        let saved = |cx: &mut VisualTestContext| {
            settings.read_with(cx, |s, _| (s.setup.clone(), s.build.clone()))
        };
        cx.simulate_input("echo safe");
        // Turning it on keeps what is on screen, which is what will run.
        click(cx, "run-setup-worktrees");
        assert_eq!(saved(cx), ("echo safe".into(), String::new()));
        click(cx, "run-setup-input");
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("touch once");
        cx.simulate_keystrokes("enter");
        wait_for(cx, "Setup", |cx| {
            dir.path().join("once").exists() && cx.debug_bounds("run-setup").is_some()
        });
        click(cx, "run-build-input");
        cx.simulate_input("true");
        cx.simulate_keystrokes("enter");
        assert_eq!(saved(cx), ("echo safe".into(), "true".into()));
        assert!(cx.debug_bounds("run-setup-unsaved").is_some());
        assert!(cx.debug_bounds("run-reload").is_none(), "no other thread");
        click(cx, "run-save");
        assert_eq!(saved(cx), ("touch once".into(), "true".into()));
        assert!(cx.debug_bounds("run-setup-unsaved").is_none());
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
        click(cx, "run-edit");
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
                ..Environment::default()
            }
        );

        settings.update(cx, |s, cx| {
            s.build = r#"printf '%s' "$PORT" > result"#.into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("run-reload").is_none());
        click(cx, "run-edit");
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

    fn wait_for(
        cx: &mut VisualTestContext,
        what: &str,
        ready: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready(cx) {
            assert!(Instant::now() < deadline, "waited for {what}");
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn values_of_overrides_are_on_screen_only_while_they_are_edited(cx: &mut TestAppContext) {
        let (_dir, _settings, cx) = open(cx);
        assert!(cx.debug_bounds("run-variables").is_none());
        click(cx, "run-edit");
        cx.simulate_input("API_KEY=secret");
        assert!(cx.debug_bounds("run-variables").is_some());
        // Saving is one end of editing.
        click(cx, "run-save");
        assert!(cx.debug_bounds("run-variables").is_none());
        click(cx, "run-edit");
        assert!(cx.debug_bounds("run-variables").is_some());
        // Going to another field is the other, by click or by Tab.
        click(cx, "run-build-input");
        assert!(cx.debug_bounds("run-variables").is_none());
        click(cx, "run-edit");
        cx.simulate_keystrokes("shift-tab");
        cx.run_until_parked();
        assert!(cx.debug_bounds("run-variables").is_none());
    }

    #[test]
    fn the_names_of_overrides_never_give_away_a_value() {
        let names = |variables: &str| {
            let env = Environment {
                variables: variables.into(),
                ..Environment::default()
            };
            env.names()
        };
        assert_eq!(names("\n"), "No environment overrides");
        assert_eq!(names("KEY=sk-1\n\nPORT=80\n"), "2 overrides: KEY, PORT");
        assert_eq!(names("KEY=sk-1\nsk-2"), "2 overrides");
        assert_eq!(names("sk-1"), "1 override");
    }

    #[gpui::test]
    fn a_worktree_runs_the_project_action_only_inside_its_own_checkout(cx: &mut TestAppContext) {
        use globe_core::git::{self, Stop, Target};
        let temp = tempfile::tempdir().unwrap();
        let project = crate::chat::tests::worktrees::project(temp.path());
        let root = temp.path().canonicalize().unwrap().join("thread");
        let tree = git::create(&project, &root, "globe/action", None, &Stop::default()).unwrap();
        fs::write(project.join("t3.json"),
            r#"{"scripts":[{"name":"Check","command":"printf %s \"$T3_PROJECT_ROOT\" > result","runOnWorktreeCreate":true}]}"#
        ).unwrap();
        fs::write(
            root.join("t3.json"),
            r#"{"scripts":[{"name":"Check","command":"echo wrong > result"}]}"#,
        )
        .unwrap();
        let workspace = Workspace::Worktree(Target {
            project: project.clone(),
            root: root.clone(),
            tree,
        });
        let (_settings, w) = open_in(cx, workspace);
        click(w, "t3-scripts");
        wait_for(w, "worktree actions", |w| {
            w.debug_bounds("t3-script-0").is_some()
        });
        click(w, "t3-script-0");
        assert!(!root.join("result").exists());
        click(w, "script-run");
        let result = root.join("result");
        wait_for(w, "worktree action", |w| {
            result.exists() && w.debug_bounds("script-run").is_some()
        });
        assert_eq!(
            fs::read_to_string(result).unwrap(),
            project.to_string_lossy()
        );
        assert!(!project.join("result").exists());
    }

    #[gpui::test]
    fn a_project_action_runs_only_the_reviewed_command_in_this_workspace(cx: &mut TestAppContext) {
        let (dir, settings, w) = open(cx);
        let file = dir.path().join("t3.json");
        let result = dir.path().join("result");
        fs::write(&file, r#"{"scripts":[{"name":"Check","command":"printf %s \"$T3_PROJECT_ROOT\" > result","runOnWorktreeCreate":true}]}"#).unwrap();
        click(w, "t3-scripts");
        wait_for(w, "Project actions", |w| {
            w.debug_bounds("t3-script-0").is_some()
        });
        click(w, "t3-script-0");
        assert!(!result.exists());
        fs::write(
            &file,
            r#"{"scripts":[{"name":"Check","command":"echo wrong > result"}]}"#,
        )
        .unwrap();
        click(w, "script-run");
        wait_for(w, "command", |w| {
            result.exists() && w.debug_bounds("script-run").is_some()
        });
        assert_eq!(
            fs::read_to_string(result).unwrap(),
            dir.path().to_string_lossy()
        );
        assert_eq!(
            settings.read_with(w, |s, _| s.clone()),
            Environment::default()
        );
    }

    #[gpui::test]
    fn enter_runs_a_command_and_a_server_does_not_block_the_others(cx: &mut TestAppContext) {
        let (dir, _settings, cx) = open(cx);
        click(cx, "run-launch-input");
        cx.simulate_input("sleep 60");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds("run-launch-stop").is_some());
        click(cx, "run-build-input");
        cx.simulate_input("echo built > result");
        cx.simulate_keystrokes("enter");
        let result = dir.path().join("result");
        wait_for(cx, "Build", |cx| {
            result.exists() && cx.debug_bounds("run-build").is_some()
        });
        assert!(cx.debug_bounds("run-launch-stop").is_some());
        assert!(cx.debug_bounds("run-launch-output").is_some());
        click(cx, "run-launch-stop");
        wait_for(cx, "Launch to stop", |cx| {
            cx.debug_bounds("run-launch").is_some()
        });
    }

    #[gpui::test]
    fn output_can_be_copied_and_stays_where_the_user_reads(cx: &mut TestAppContext) {
        let (dir, _settings, cx) = open(cx);
        cx.simulate_input(
            "i=0; while [ $i -lt 300 ]; do echo line $i; i=$((i+1)); done; read answer; echo got $answer; i=0; while [ $i -lt 40 ]; do echo more; i=$((i+1)); done; touch end; read answer",
        );
        cx.simulate_keystrokes("enter");
        wait_for(cx, "output", |cx| cx.debug_bounds("run-copy").is_some());
        let copied = |cx: &mut VisualTestContext| {
            click(cx, "run-copy");
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default()
        };
        wait_for(cx, "300 lines", |cx| copied(cx).ends_with("line 299"));
        assert!(copied(cx).starts_with("line 0\nline 1\n"));

        assert!(cx.debug_bounds("run-end").is_none());
        let point = cx.debug_bounds("run-log").unwrap().center();
        let wheel = |cx: &mut VisualTestContext, lines: f32| {
            cx.simulate_event(ScrollEvent {
                position: point,
                delta: ScrollDelta::Lines(gpui::point(0., lines)),
                ..Default::default()
            });
            cx.run_until_parked();
        };
        wheel(cx, 5.);
        assert!(cx.debug_bounds("run-end").is_some());
        click(cx, "run-log");
        // Typing goes to the command, and shows its end again.
        cx.simulate_input("yes");
        cx.simulate_keystrokes("enter");
        wheel(cx, 5.);
        wait_for(cx, "the rest", |_| dir.path().join("end").exists());
        wait_for(cx, "its output", |cx| copied(cx).ends_with("more"));
        assert!(copied(cx).contains("got yes"));
        assert!(cx.debug_bounds("run-end").is_some());
        click(cx, "run-end");
        assert!(cx.debug_bounds("run-end").is_none());
        click(cx, "run-setup-stop");
    }

    #[gpui::test]
    fn a_running_server_can_be_opened(cx: &mut TestAppContext) {
        let (_dir, _settings, cx) = open(cx);
        cx.simulate_input("echo http://localhost:5173/; sleep 60");
        cx.simulate_keystrokes("enter");
        wait_for(cx, "the address", |cx| {
            cx.debug_bounds("run-open").is_some()
        });
        click(cx, "run-open");
        assert_eq!(cx.opened_url().unwrap(), "http://localhost:5173/");
        click(cx, "run-setup-stop");
        wait_for(cx, "the end", |cx| cx.debug_bounds("run-setup").is_some());
        assert!(cx.debug_bounds("run-open").is_none());
    }

    #[gpui::test]
    fn output_says_when_its_start_was_dropped(cx: &mut TestAppContext) {
        let (dir, _settings, cx) = open(cx);
        for (lines, dropped) in [(5_000, false), (21_000, true)] {
            click(cx, "run-setup-input");
            cx.simulate_keystrokes("secondary-a");
            cx.simulate_input(&format!("yes | head -{lines}; touch {lines}"));
            cx.simulate_keystrokes("enter");
            wait_for(cx, "the end", |cx| {
                dir.path().join(lines.to_string()).exists()
                    && cx.debug_bounds("run-setup").is_some()
            });
            // The panel shows new output once a frame, so the last of it can come a
            // frame after the end.
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("run-dropped").is_some(), dropped);
        }
    }
}
