use super::{
    Panel, Project, Shell, Theme,
    team::{Finish, Saved, TeamEditor},
};
use crate::{
    chat::permissions,
    glyph, logo,
    model_picker::{ModelPicker, Picked, popover},
    models::{self, Model},
    press::{Fixed, Press},
    spaces::{InheritedWorkspace, ThreadEnvMode, starts_on},
    ui::{self, Tip, button},
};
use globe_core::runtime::Permissions;
use globe_engine::thread::WorkspaceChoice;
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};

const SYMBOLS: [(&str, &str); 10] = [
    ("", "Initials"),
    ("✦", "Spark"),
    ("☾", "Moon"),
    ("☀", "Sun"),
    ("◆", "Diamond"),
    ("✿", "Flower"),
    ("♞", "Knight"),
    ("⌘", "Command"),
    ("∞", "Infinity"),
    ("⚑", "Flag"),
];

pub(super) struct Editor {
    name: Entity<InputState>,
    has_board: bool,
    team: Option<Entity<TeamEditor>>,
    symbol: String,
    model: Model,
    workspace: Option<ThreadEnvMode>,
    permissions: Permissions,
    instructions: Option<bool>,
    picker: Option<Entity<ModelPicker>>,
    from_sidebar: bool,
}

fn initials(name: &str) -> String {
    let letters: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|part| part.chars().next())
        .flat_map(char::to_uppercase)
        .take(2)
        .collect();
    if letters.is_empty() {
        "✦".into()
    } else {
        letters
    }
}

impl Project {
    pub(super) fn symbol(&self) -> String {
        if self.profile.symbol.is_empty() {
            initials(&self.name())
        } else {
            self.profile.symbol.clone()
        }
    }

    pub(super) fn emblem(&self, edge: f32) -> Div {
        emblem(self.theme, self.symbol(), edge)
    }
}

fn emblem(theme: Theme, symbol: String, edge: f32) -> Div {
    let scale = if symbol.chars().count() == 1 {
        0.56
    } else {
        0.4
    };
    div()
        .size(px(edge))
        .flex_shrink_0()
        .rounded(px(edge * 0.31))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .text_color(rgb(0x272032))
        .text_size(px(edge * scale))
        .font_weight(FontWeight::BOLD)
        .bg(linear_gradient(
            145.,
            linear_color_stop(rgb(theme.top.colors().1), 0.),
            linear_color_stop(rgb(theme.bottom.colors().1), 1.),
        ))
        .child(symbol)
}

impl Shell {
    pub(super) fn open_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_some() || self.spaces[self.active].origin == super::Origin::Scratch {
            return;
        }
        let from_sidebar = self.panel.is_none();
        self.open_settings(window, cx);
        self.select_panel(Panel::Spaces, window, cx);
        self.page_scroll = ScrollHandle::new();
        let project = &self.spaces[self.active].project;
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(project.folder_name())
                .default_value(project.profile.name.clone())
                .validate(|s, _| s.chars().count() <= 120)
        });
        cx.subscribe_in(
            &name,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.finish_profile(true, window, cx),
                _ => {}
            },
        )
        .detach();
        name.update(cx, |field, cx| field.select_all(window, cx));
        name.focus_handle(cx).focus(window, cx);
        self.profile = Some(Editor {
            name,
            has_board: self.has_board(self.active),
            team: None,
            symbol: project.profile.symbol.clone(),
            model: project.profile.model.clone(),
            workspace: project.profile.workspace,
            permissions: project.profile.permissions,
            instructions: project.instructions,
            picker: None,
            from_sidebar,
        });
        cx.notify();
    }

    pub(super) fn open_team(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_board(self.active) {
            return;
        }
        self.enable_board(self.active, cx);
        self.open_profile(window, cx);
        let Some(editor) = self.profile.as_mut() else {
            return;
        };
        let space = &self.spaces[self.active];
        let team = cx.new(|cx| {
            TeamEditor::new(
                space.board.clone(),
                space.project.team(),
                self.board_name.clone(),
                window,
                cx,
            )
        });
        cx.subscribe_in(&team, window, |this, team, finish: &Finish, w, cx| {
            if this
                .profile
                .as_ref()
                .and_then(|profile| profile.team.as_ref())
                == Some(team)
            {
                this.finish_profile(matches!(finish, Finish::Save), w, cx);
            }
        })
        .detach();
        cx.subscribe_in(
            &team,
            window,
            |this, _, _: &crate::chat::scratch::OpenAccounts, w, cx| {
                this.select_panel(Panel::Subscriptions, w, cx);
            },
        )
        .detach();
        editor.team = Some(team);
        self.page_scroll = ScrollHandle::new();
        cx.notify();
    }

    fn finish_profile(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.profile.take() else {
            return;
        };
        if save {
            if let Some(team) = &editor.team {
                let Saved::Team(chosen) = team.update(cx, |team, cx| team.save(cx)) else {
                    self.profile = Some(editor);
                    return;
                };
                let name = team.read(cx).username(cx);
                if name != self.board_name {
                    self.board_username(Some(name));
                }
                self.spaces[self.active].project.profile.board.team = Some(chosen);
            }
            let profile = &mut self.spaces[self.active].project.profile;
            profile.name = editor.name.read(cx).value().trim().to_owned();
            profile.symbol = editor.symbol;
            let before = profile.starts_on();
            let previous_workspace = profile.starting_workspace();
            profile.workspace = editor.workspace;
            profile.permissions = editor.permissions;
            // First, because the model decides what a thread can start on.
            self.apply_default(self.active, editor.model, cx);
            self.save();
            let space = &self.spaces[self.active];
            for chat in &space.threads {
                chat.update(cx, |chat, cx| chat.label_project(&space.project, cx));
            }
            let workspace = space.project.profile.starting_workspace();
            if workspace != previous_workspace {
                let selected = &space.threads[space.selected];
                if space
                    .project
                    .groups
                    .members(selected.read(cx).id())
                    .is_none()
                {
                    selected.update(cx, |chat, cx| chat.start_workspace(workspace, cx));
                }
            }
            let now = space.project.profile.starts_on();
            if now != before {
                for chat in &space.threads {
                    chat.update(cx, |chat, cx| chat.start_on(now, cx));
                }
            }
            self.set_instructions(self.active, editor.instructions, cx);
        }
        if editor.from_sidebar {
            self.close_settings(window, cx);
        } else {
            self.page_scroll = ScrollHandle::new();
            self.focus_page(window, cx);
            cx.notify();
        }
    }

    pub(super) fn escape_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.profile
            && let Some(team) = &editor.team
            && team.update(cx, |team, cx| team.close(window, cx))
        {
            return;
        }
        if let Some(editor) = &mut self.profile
            && editor.picker.take().is_some()
        {
            editor.name.focus_handle(cx).focus(window, cx);
            cx.notify();
        } else {
            self.finish_profile(false, window, cx);
        }
    }

    fn choose_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.profile else {
            return;
        };
        let picker = cx.new(|cx| ModelPicker::new(editor.model.clone(), window, cx));
        cx.subscribe_in(
            &picker,
            window,
            |this, picker, event: &Picked, window, cx| {
                if let Some(editor) = &mut this.profile
                    && editor.picker.as_ref() == Some(picker)
                {
                    if let Picked::Model(model) = event {
                        editor.model = model.clone();
                    }
                    this.escape_profile(window, cx);
                }
            },
        )
        .detach();
        picker.read(cx).focus_handle(cx).focus(window, cx);
        editor.picker = Some(picker);
        cx.notify();
    }
}

impl Editor {
    pub(super) fn update_model_if_unchanged(&mut self, before: &Model, after: &Model) {
        if self.model == *before {
            self.model.clone_from(after);
        }
    }

    pub(super) fn rename_if_unchanged(
        &self,
        before: &str,
        title: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.name.read(cx).value() == before {
            self.name.update(cx, |field, cx| {
                field.set_value(title, window, cx);
                field.select_all(window, cx);
            });
        }
    }

    /// Goes beside Cancel and Save, because the smallest window has no room for
    /// another line.
    fn instructions_switch(&self, cx: &mut Context<Shell>) -> Div {
        const NAME: &str = "Project instructions";
        let on = self.instructions == Some(true);
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(10.))
            .child(
                ui::switch("profile-instructions", NAME, on)
                    .acts_on(if on { "turn off" } else { "turn on" })
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(editor) = &mut shell.profile {
                            editor.instructions = Some(!on);
                            cx.notify();
                        }
                    })),
            )
            .child(
                div()
                    .id("profile-instructions-name")
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(ui::TEXT)
                    .tooltip(Tip::view(
                        "Agents follow the project’s CLAUDE.md or AGENTS.md. A Codex thread keeps what it started with",
                    ))
                    .child(NAME),
            )
    }

    fn workspace_choice(&self, source: InheritedWorkspace, cx: &mut Context<Shell>) -> Div {
        let name = match source.choice() {
            WorkspaceChoice::Project => "Local",
            WorkspaceChoice::NewWorktree => "New worktree",
        };
        let (label, tip) = match source {
            InheritedWorkspace::Environment(_) => (
                format!("Environment · {name}"),
                "Use the choice for this computer in Repositories → Worktree settings.".to_owned(),
            ),
            InheritedWorkspace::File(_) => (
                format!("t3.json · {name}"),
                "Inherit the project’s t3.json when opening it. This only affects new Git threads."
                    .to_owned(),
            ),
            InheritedWorkspace::BuiltIn => (
                format!("Globe · {name}"),
                "Use Globe’s choice until the project declares defaultThreadEnvMode in t3.json."
                    .to_owned(),
            ),
            InheritedWorkspace::Unavailable(reason) => (
                format!("⚠ Globe · {name}"),
                format!("{reason} Using Globe’s choice. Reopen the project after fixing the file."),
            ),
        };
        let buttons = [
            ("profile-workspace-inherit", None, label, tip),
            (
                "profile-workspace-local",
                Some(ThreadEnvMode::Local),
                "Local".into(),
                "Always start in the project folder, including its uncommitted changes.".into(),
            ),
            (
                "profile-workspace-worktree",
                Some(ThreadEnvMode::Worktree),
                "New worktree".into(),
                "Always start new Git threads on a separate branch in a new folder.".into(),
            ),
        ];
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .mr(px(4.))
                    .child("Workspace"),
            )
            .children(buttons.into_iter().map(|(id, mode, label, tip)| {
                button(id, label.clone())
                    .small()
                    .h(px(28.))
                    .px(px(7.))
                    .selected(self.workspace == mode)
                    .tip(tip)
                    .acts_on((self.name.entity_id(), label))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(editor) = &mut shell.profile {
                            editor.workspace = mode;
                            cx.notify();
                        }
                    }))
            }))
    }

    /// Bypass is left out, because each thread asks for it by itself.
    fn permissions_choice(&self, cx: &mut Context<Shell>) -> Div {
        if self.model.provider == crate::accounts::Provider::Acp {
            return div()
                .text_color(ui::MUTED)
                .child("The ACP agent manages its own access.");
        }
        let provider = self.model.provider;
        let policy = globe_core::policy::current();
        let chosen = starts_on(policy.runtime_default(Some(self.permissions)), provider);
        if policy.default_locked() {
            return div().text_color(ui::MUTED).child(format!(
                "{} · Set by your organization",
                permissions::name(chosen)
            ));
        }
        let choices = permissions::choices(provider).iter().copied();
        let choices = choices
            .filter(|choice| *choice != Permissions::Bypass && policy.check_mode(*choice).is_ok());
        div()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .children(choices.map(|choice| {
                let name = permissions::name(choice);
                button(SharedString::from(format!("profile-{choice:?}")), name)
                    .small()
                    .h(px(28.))
                    .px(px(7.))
                    .selected(chosen == choice)
                    .tip(permissions::detail(choice, provider))
                    .acts_on(name)
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(editor) = &mut shell.profile {
                            editor.permissions = choice;
                            cx.notify();
                        }
                    }))
            }))
    }

    pub(super) fn view(&self, project: &Project, cx: &mut Context<Shell>) -> Div {
        if let Some(team) = &self.team {
            return div()
                .debug_selector(|| "profile-editor".into())
                .w_full()
                .max_w(px(480.))
                .child(team.clone());
        }
        let theme = project.theme;
        let name = self.name.read(cx).value();
        let name = match name.trim() {
            "" => project.folder_name(),
            name => name.to_owned(),
        };
        let letters = initials(&name);
        let symbol = if self.symbol.is_empty() {
            letters.clone()
        } else {
            self.symbol.clone()
        };
        let path = ui::path(&project.root).replace(['\n', '\r'], " ");
        let caption = |label: &'static str| {
            div()
                .text_size(px(13.))
                .text_color(ui::TEXT)
                .font_weight(FontWeight::MEDIUM)
                .mb(px(4.))
                .child(label)
        };
        let preview = div()
            .flex()
            .items_center()
            .gap(px(14.))
            .rounded(px(14.))
            .px(px(13.))
            .py(px(6.))
            .bg(linear_gradient(
                130.,
                linear_color_stop(rgb(theme.top.colors().0), 0.),
                linear_color_stop(rgb(theme.bottom.colors().0), 1.),
            ))
            .child(emblem(theme, symbol, 36.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgba(0xffffffe0))
                            .child(format!("{} · {}", theme.top.name(), theme.bottom.name())),
                    ),
            );
        let symbols = div()
            .flex()
            .gap(px(5.))
            .children(SYMBOLS.into_iter().enumerate().map(|(i, (symbol, label))| {
                let selected = self.symbol == symbol;
                div()
                    .id(("profile-symbol", i))
                    .debug_selector(move || format!("profile-symbol-{i}"))
                    .role(Role::Button)
                    .aria_label(label)
                    .tooltip(Tip::view(label))
                    .aria_selected(selected)
                    .flex_1()
                    .min_w_0()
                    .h(px(35.))
                    .rounded(px(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(if i == 0 { 13. } else { 18. }))
                    .bg(ui::HOVER)
                    .when(!selected, |s| s.hover(|s| s.bg(rgba(0xffffff24))))
                    .when(selected, |s| {
                        s.bg(rgb(theme.bottom.colors().1)).text_color(rgb(0x272032))
                    })
                    .child(if i == 0 {
                        letters.clone()
                    } else {
                        symbol.to_owned()
                    })
                    .acts_on(Fixed)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = &mut this.profile {
                            editor.symbol = symbol.to_owned();
                            cx.notify();
                        }
                    }))
            }));
        div()
            .debug_selector(|| "profile-editor".into())
            .w_full()
            .max_w(px(480.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div().child(preview).child(
                    div()
                        .mt(px(6.))
                        .text_size(px(12.))
                        .text_color(ui::MUTED)
                        .truncate()
                        .text_ellipsis_start()
                        .child(path),
                ),
            )
            .when(self.has_board, |form| {
                form.child(
                    button("profile-board", "Message board settings")
                        .w_full()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.open_team(w, cx))),
                )
            })
            .child(
                div().child(caption("Project name")).child(
                    div()
                        .debug_selector(|| "profile-name".into())
                        .child(Input::new(&self.name).aria_label("Project name")),
                ),
            )
            .child(div().child(caption("Symbol")).child(symbols))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        // The open panel covers the caption, except where its corner is round.
                        div()
                            .w_full()
                            .child(
                                caption("Model for new threads")
                                    .when(self.picker.is_some(), |el| el.opacity(0.)),
                            )
                            .child(
                                button("profile-model", "Choose the model for new threads")
                                    .w_full()
                                    .h(px(32.))
                                    .children(self.picker.as_ref().map(popover))
                                    .child(logo::mark(self.model.provider, px(15.)).mr(px(8.)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(models::name(&self.model, cx)),
                                    )
                                    .child(glyph::OPEN.draw(px(16.), ui::MUTED))
                                    .acts_on(Fixed)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.choose_default(window, cx)
                                    })),
                            ),
                    )
                    .when(
                        super::Origin::of(&project.root, cx) == super::Origin::Project,
                        |form| {
                            form.child(
                                self.workspace_choice(project.profile.workspace_source(), cx),
                            )
                        },
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(caption("Permissions"))
                            .child(self.permissions_choice(cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(self.instructions_switch(cx))
                    .child(button("profile-cancel", "Cancel").acts_on(Fixed).on_click(
                        cx.listener(|this, _, window, cx| this.finish_profile(false, window, cx)),
                    ))
                    .child(
                        button("profile-save", "Save")
                            .main()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.finish_profile(true, window, cx)
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests;
