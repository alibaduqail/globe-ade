use super::{Shell, imports::Picker, subscriptions::Readiness};
use crate::{
    glyph,
    press::Fixed,
    spaces::Profile,
    theme::{Grain, Hue, Theme},
    ui::{self, button},
};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Accounts,
    Projects,
    New,
}

pub(super) const THEME: Theme = Theme {
    top: Hue::Lagoon,
    bottom: Hue::Iris,
    grain: Grain::MIDDLE,
};

impl Shell {
    /// Only a fresh profile on the way in inherits the sign-in from Accounts.
    pub(super) fn initial_profile(&self, cx: &App) -> Profile {
        let mut profile = Profile::default();
        if self.placeholder
            && let Readiness::Ready(provider) = self.subscriptions.read(cx).readiness()
        {
            profile.model.provider = provider;
        }
        profile
    }

    /// The form for a new project was opened from the app, and not on the way in.
    pub(super) fn makes_another(&self) -> bool {
        let form = self.new_project.as_ref();
        self.welcome == Some(Step::New) && form.is_some_and(|form| form.within)
    }

    pub(super) fn welcome_view(
        &self,
        step: Step,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let compact = viewport.height < px(640.) || viewport.width < px(960.);
        let card_width = (viewport.width - px(48.)).min(px(680.));
        let editor = self.editing_agent().filter(|_| step == Step::Accounts);
        let (title, height) = match step {
            Step::Accounts if editor.is_some_and(|form| form.editing_models()) => {
                ("Manage local agent", px(624.))
            }
            Step::Accounts if editor.is_some() => ("Add a local ACP agent", px(624.)),
            Step::Accounts => ("Set up a coding agent", px(624.)),
            // Someone without a project has nothing to import.
            Step::Projects if self.picker.as_ref().is_some_and(Picker::nothing) => {
                ("Your first project", px(486.))
            }
            Step::Projects => ("Import projects", px(656.)),
            Step::New => ("New project", px(536.)),
        };
        let readiness = self.subscriptions.read(cx).readiness();
        let ready = self.local_agents.iter().any(|agent| agent.enabled())
            || matches!(readiness, Readiness::Ready(_));
        let unavailable = !ready && readiness == Readiness::Unavailable;
        let heading = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .text_size(px(if compact { 19. } else { 23. }))
            .font_weight(FontWeight::SEMIBOLD)
            .child(title)
            .child(div().flex_1())
            .when(step == Step::Accounts && editor.is_none(), |s| {
                s.child(self.add_agent_button(cx))
            })
            .when(
                (step == Step::Accounts && editor.is_none())
                    || (step == Step::Projects && self.picker.is_some()),
                |s| {
                    s.child(
                        button("welcome-refresh", "Refresh")
                            .acts_on(Fixed)
                            .on_click(cx.listener(move |this, _, _, cx| match step {
                                Step::Accounts => {
                                    this.subscriptions.update(cx, |view, cx| view.refresh(cx))
                                }
                                _ => this.refresh_projects(cx),
                            })),
                    )
                },
            );
        let card = div()
            .debug_selector(|| "welcome-card".into())
            .w(card_width)
            .h(height.min(viewport.height - px(if compact { 78. } else { 118. })))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(if compact { 10. } else { 18. }))
            .px(px(if compact { 18. } else { 36. }))
            .py(px(if compact { 12. } else { 32. }))
            .rounded(px(16.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::SIDEBAR)
            .text_size(px(14.))
            .child(heading)
            .when_some(self.error, |s, message| {
                s.child(div().text_color(ui::DANGER).child(message))
            });
        let footer = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between();
        let (body, footer) = match step {
            Step::Accounts if let Some(form) = editor => (
                self.agent_fields(form, cx).into_any_element(),
                self.agent_actions(form, cx),
            ),
            Step::Accounts => {
                let accounts = div()
                    .id("welcome-accounts")
                    .debug_selector(|| "welcome-accounts".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(!self.local_agents.is_empty(), |body| {
                        body.child(self.local_providers(cx))
                    })
                    .child(self.subscriptions.clone());
                // Going on without an agent works, but it isn't what the page is for.
                let (label, name) = if unavailable {
                    ("Choose project  →", "Choose project")
                } else {
                    ("Continue  →", "Continue")
                };
                let next = button("welcome-next", label)
                    .name(name)
                    .when(!unavailable, ui::Button::main)
                    .h(px(36.))
                    .px(px(18.))
                    .text_size(px(14.))
                    .acts_on(Fixed)
                    .on_click(
                        cx.listener(|this, _, w, cx| this.welcome_step(Step::Projects, w, cx)),
                    );
                let footer = footer
                    .text_size(px(13.))
                    .text_color(ui::MUTED)
                    .child(
                        button("welcome-connect", "Connect to a T3 Code server")
                            .quiet()
                            .small()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, w, cx| this.switch_environment(w, cx))),
                    )
                    .child(next);
                (accounts.into_any_element(), footer)
            }
            Step::Projects => {
                let nothing = self.picker.as_ref().is_some_and(Picker::nothing);
                let projects = match &self.picker {
                    Some(_) if nothing => first_project(cx),
                    Some(picker) => picker.view(cx),
                    None => div()
                        .flex_1()
                        .text_color(ui::MUTED)
                        .child("Looking for local projects…"),
                };
                let back = button("welcome-back", "←  Back")
                    .quiet()
                    .acts_on(Fixed)
                    .on_click(
                        cx.listener(|this, _, w, cx| this.welcome_step(Step::Accounts, w, cx)),
                    );
                let skip = button("welcome-skip", "Skip for now")
                    .quiet()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.skip_welcome(w, cx)));
                let ways = div().flex().gap(px(8.)).child(
                    button("welcome-scratch", "No project")
                        .tip("Start a thread in its own scratch folder")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.new_scratch(w, cx))),
                );
                let ways = match nothing {
                    true => ways,
                    false => ways.child(new_button(cx)).child(open_button(cx)),
                };
                (
                    projects.into_any_element(),
                    footer.child(back).child(ways.child(skip)),
                )
            }
            Step::New => {
                let label = self
                    .new_project
                    .as_ref()
                    .map_or("←  Back", |f| f.back_label());
                let back = button("welcome-back", label)
                    .quiet()
                    .acts_on(label)
                    .on_click(cx.listener(|this, _, w, cx| this.leave_new_project(w, cx)));
                let footer = footer.child(back);
                match &self.new_project {
                    Some(form) => (
                        self.new_project_view(form, compact, cx).into_any_element(),
                        footer.child(self.new_project_button(form, cx)),
                    ),
                    None => (div().into_any_element(), footer),
                }
            }
        };

        div()
            .debug_selector(|| "welcome".into())
            .size_full()
            .bg(ui::CARD)
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap(px(if compact { 10. } else { 24. }))
            .when(!self.makes_another(), |root| {
                root.child(brand(step, ready, card_width))
            })
            .child(card.child(body).child(footer))
    }
}

fn open_button(cx: &mut Context<Shell>) -> ui::Button {
    button("welcome-open", "Open folder…")
        .acts_on(Fixed)
        .on_click(cx.listener(|this, _, w, cx| this.choose_folder(w, cx)))
}

fn new_button(cx: &mut Context<Shell>) -> ui::Button {
    button("welcome-new", "New project…")
        .acts_on(Fixed)
        .on_click(cx.listener(|this, _, w, cx| this.welcome_step(Step::New, w, cx)))
}

/// The two ways to begin, for someone whose computer has no project Globe knows.
fn first_project(cx: &mut Context<Shell>) -> Div {
    let way = |title, text, button: ui::Button| {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().text_color(ui::MUTED).child(text))
            .child(button.mt(px(6.)))
    };
    div()
        .debug_selector(|| "first-project".into())
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(26.))
        .child(
            div().text_color(ui::MUTED).child(
                "A project is a folder with your files. Agents read and change what is in it.",
            ),
        )
        .child(way(
            "Create a project",
            "Start in a new folder or clone a Git repository.",
            new_button(cx).main(),
        ))
        .child(way(
            "Open a project",
            "Choose an existing folder or a Git checkout.",
            open_button(cx),
        ))
}

fn brand(step: Step, ready: bool, width: Pixels) -> Div {
    let accounts = step == Step::Accounts;
    let label = |text, number: AnyElement, active| {
        div()
            .flex()
            .items_center()
            .gap(px(7.))
            .text_size(px(13.))
            .text_color(if active { ui::STRONG } else { ui::MUTED })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(21.))
                    .rounded_full()
                    .bg(if active { ui::ACCENT } else { ui::RAISED })
                    .text_color(if active { ui::ON_ACCENT } else { ui::MUTED })
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(number),
            )
            .child(text)
    };
    let first = if ready && !accounts {
        glyph::CHECK.draw(px(14.), ui::GOOD).into_any_element()
    } else {
        "1".into_any_element()
    };
    div()
        .debug_selector(|| "welcome-brand".into())
        .w(width)
        .flex()
        .h(px(38.))
        .items_center()
        .gap(px(10.))
        .px(px(5.))
        .child(
            svg()
                .data(include_bytes!("../../../../assets/globe-mark.svg"))
                .size(px(27.))
                .text_color(ui::ACCENT),
        )
        .child(
            div()
                .text_size(px(19.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Globe ADE"),
        )
        .child(div().flex_1())
        .child(label("Agents", first, accounts))
        .child(div().w(px(22.)).h(px(1.)).bg(ui::BORDER))
        .child(label("Projects", "2".into_any_element(), !accounts))
}
