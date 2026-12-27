use super::{
    Panel, Project, Shell, Theme,
    team::{Kept, Saved, Seated, TeamEditor},
};
use crate::{
    chat::{permissions, scratch::OpenAccounts},
    glyph, logo,
    model_picker::{ModelPicker, Picked, popover},
    models::{self, Model},
    press::{Fixed, Press},
    spaces::starts_on,
    ui::{self, Tip, button},
};
use globe_core::runtime::Permissions;
use globe_engine::board::CloudSeat;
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
    symbol: String,
    model: Model,
    permissions: Permissions,
    instructions: Option<bool>,
    picker: Option<Entity<ModelPicker>>,
    /// Only a host has a board for a team to work on.
    pub(super) team: Option<Entity<TeamEditor>>,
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
        if self.profile.is_some() {
            return;
        }
        let from_sidebar = self.panel.is_none();
        self.open_settings(window, cx);
        self.panel = Some(Panel::Spaces);
        // The list says where the profile of one on another computer is.
        if self.spaces[self.active].is_elsewhere() {
            cx.notify();
            return;
        }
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
        let team = self.host.apart().then(|| {
            let (saved, team) = (project.profile.team.clone(), project.team());
            let (board, user) = (
                self.spaces[self.active].board.clone(),
                self.username.text().to_owned(),
            );
            cx.new(|cx| TeamEditor::new(board, saved, team, user, window, cx))
        });
        if let Some(team) = &team {
            cx.subscribe_in(team, window, |this, _, _: &Kept, window, cx| {
                this.finish_profile(true, window, cx);
            })
            .detach();
            cx.subscribe(team, |this, _, Seated(cloud), cx| {
                this.seat_cloud(cloud, cx)
            })
            .detach();
            cx.subscribe_in(team, window, |this, _, _: &OpenAccounts, window, cx| {
                this.select_panel(Panel::Subscriptions, window, cx);
            })
            .detach();
        }
        self.profile = Some(Editor {
            name,
            symbol: project.profile.symbol.clone(),
            model: project.profile.model.clone(),
            permissions: project.profile.permissions,
            instructions: project.instructions,
            picker: None,
            team,
            from_sidebar,
        });
        cx.notify();
    }

    fn seat_cloud(&mut self, cloud: &[CloudSeat], cx: &mut Context<Self>) {
        let project = &mut self.spaces[self.active].project;
        let mut team = project.team();
        team.cloud = cloud.to_vec();
        // The page says what is wrong with a name.
        if team.check(self.username.text()).is_ok() {
            project.profile.team = Some(team);
            self.save();
            self.share_teams(cx);
        }
    }

    fn finish_profile(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let team = self.profile.as_ref().and_then(|editor| editor.team.clone());
        let team = match team.filter(|_| save) {
            Some(team) => match team.update(cx, |team, cx| team.save(cx)) {
                Saved::Team(team) => Some(team),
                Saved::NotYet => return,
            },
            None => None,
        };
        let Some(editor) = self.profile.take() else {
            return;
        };
        if save {
            let profile = &mut self.spaces[self.active].project.profile;
            profile.name = editor.name.read(cx).value().trim().to_owned();
            profile.symbol = editor.symbol;
            let before = profile.starts_on();
            profile.permissions = editor.permissions;
            if let Some(team) = team {
                profile.team = team;
            }
            // First, because the model decides what a thread can start on.
            self.set_default(editor.model, cx);
            let space = &self.spaces[self.active];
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
        if let Some(editor) = &mut self.profile
            && editor.picker.take().is_some()
        {
            editor.name.focus_handle(cx).focus(window, cx);
            cx.notify();
        } else if let Some(team) = self.profile.as_ref().and_then(|editor| editor.team.clone())
            && team.update(cx, |team, cx| team.close(window, cx))
        {
        } else {
            self.finish_profile(false, window, cx);
        }
    }

    fn choose_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.profile else {
            return;
        };
        let picker = cx.new(|cx| ModelPicker::new(editor.model.clone(), None, window, cx));
        cx.subscribe_in(
            &picker,
            window,
            |this, picker, event: &Picked, window, cx| {
                if let Some(editor) = &mut this.profile
                    && editor.picker.as_ref() == Some(picker)
                {
                    if matches!(event, Picked::Accounts) {
                        return this.select_panel(Panel::Subscriptions, window, cx);
                    }
                    if let Picked::Model(model) = event {
                        editor.model = model.clone();
                        if let Some(team) = &editor.team {
                            team.update(cx, |team, cx| team.follow(model, cx));
                        }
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

    /// Bypass is left out, because each thread asks for it by itself.
    fn permissions_choice(&self, cx: &mut Context<Shell>) -> Div {
        let provider = self.model.provider;
        let chosen = starts_on(self.permissions, provider);
        let choices = permissions::choices(provider).iter().copied();
        let choices = choices.filter(|choice| *choice != Permissions::Bypass);
        div()
            .flex()
            .flex_wrap()
            // Four of them share a row with the model.
            .gap(px(4.))
            .children(choices.map(|choice| {
                let name = permissions::name(choice);
                button(SharedString::from(format!("profile-{choice:?}")), name)
                    .small()
                    .h(px(30.))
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
                .mb(px(7.))
                .child(label)
        };
        let preview = div()
            .flex()
            .items_center()
            .gap(px(14.))
            .rounded(px(14.))
            .p(px(15.))
            .bg(linear_gradient(
                130.,
                linear_color_stop(rgb(theme.top.colors().0), 0.),
                linear_color_stop(rgb(theme.bottom.colors().0), 1.),
            ))
            .child(emblem(theme, symbol, 48.))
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
            .gap(px(16.))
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
            .child(
                div().child(caption("Space name")).child(
                    div()
                        .debug_selector(|| "profile-name".into())
                        .child(Input::new(&self.name).aria_label("Space name")),
                ),
            )
            .child(div().child(caption("Symbol")).child(symbols))
            .child(
                // In one line, because the smallest window has no room for another.
                div()
                    .flex()
                    .gap(px(14.))
                    .child(
                        // The open panel covers the caption, except where its corner is round.
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                caption("Model for new threads")
                                    .when(self.picker.is_some(), |el| el.opacity(0.)),
                            )
                            .child(
                                button("profile-model", "Choose the model for new threads")
                                    .h(px(36.))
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
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(caption("They start on"))
                            .child(self.permissions_choice(cx)),
                    ),
            )
            .children(self.team.clone())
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
