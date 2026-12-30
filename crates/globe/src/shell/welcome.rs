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
        let width = viewport.width.min(px(1340.));
        let card_width = (width * 0.52).clamp(px(448.), px(660.));
        let margin = if compact { px(12.) } else { width * 0.065 };
        let artwork = (width - card_width - margin).min(viewport.height * 0.72);
        let (title, height) = match step {
            Step::Accounts => ("Accounts", px(656.)),
            // Someone without a project has nothing to import.
            Step::Projects if self.picker.as_ref().is_some_and(Picker::nothing) => {
                ("Your first project", px(486.))
            }
            Step::Projects => ("Import projects", px(656.)),
            Step::New => ("New project", px(486.)),
        };
        let ready = self.subscriptions.read(cx).readiness();
        let heading = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .text_size(px(if compact { 22. } else { 27. }))
            .font_weight(FontWeight::SEMIBOLD)
            .child(title)
            .when(
                step == Step::Accounts || (step == Step::Projects && self.picker.is_some()),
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
            .h(height.min(viewport.height - px(24.)))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(if compact { 10. } else { 18. }))
            .px(px(if compact { 18. } else { 36. }))
            .py(px(if compact { 12. } else { 32. }))
            .rounded(px(20.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::CARD)
            .shadow_lg()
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
            Step::Accounts => {
                let accounts = div()
                    .id("welcome-accounts")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.subscriptions.clone());
                // Going on without an agent works, but it isn't what the page is for.
                let (label, name) = match ready {
                    Readiness::Unavailable => ("Do this later  →", "Do this later"),
                    _ => ("Continue  →", "Continue"),
                };
                let next = button("welcome-next", label)
                    .name(name)
                    .when(ready != Readiness::Unavailable, ui::Button::main)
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
                    .child("You can also do this later, in Settings.")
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
                let ways = div().flex().gap(px(8.));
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
                let back = button("welcome-back", "←  Back")
                    .quiet()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.leave_new_project(w, cx)));
                let footer = footer.child(back);
                match &self.new_project {
                    Some(form) => (
                        self.new_project_view(form, cx).into_any_element(),
                        footer.child(self.new_project_button(form, cx)),
                    ),
                    None => (div().into_any_element(), footer),
                }
            }
        };

        // Somebody who has been here is not welcomed again. It stays their own app, with one
        // question in it.
        let another = self.makes_another();
        let theme = match another {
            true => self.spaces[self.active].project.theme,
            false => THEME,
        };
        div()
            .debug_selector(|| "welcome".into())
            .size_full()
            .relative()
            .flex()
            .justify_center()
            .bg(rgb(0x19182c))
            .child(theme.backdrop(&self.grain, None))
            .child(
                div()
                    .relative()
                    .w(width)
                    .h_full()
                    .flex()
                    .items_center()
                    .map(|page| match another {
                        true => page.justify_center(),
                        false => page.pr(margin).child(brand(
                            step,
                            matches!(ready, Readiness::Ready(_)),
                            artwork,
                        )),
                    })
                    .child(card.child(body).child(footer)),
            )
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
            "Starting from nothing?",
            "Give your project a name, and Globe makes the folder.",
            new_button(cx).main(),
        ))
        .child(way(
            "Have files already?",
            "Open the folder they are in, such as the one of your website.",
            open_button(cx),
        ))
}

fn brand(step: Step, ready: bool, width: Pixels) -> Div {
    let size = width * 0.63;
    let mark = div()
        .size(size)
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .children(
            [(1., 0.80, -0.60), (0.77, -0.96, 0.28)].map(|(scale, x, y)| {
                let radius = size * (scale * 0.5);
                div()
                    .absolute()
                    .rounded_full()
                    .size(radius * 2.)
                    .border_1()
                    .border_color(rgba(0xdcfff93d))
                    .child(
                        div()
                            .absolute()
                            .left(radius * (1. + x) - px(5.))
                            .top(radius * (1. + y) - px(5.))
                            .size(px(8.))
                            .rounded_full()
                            .bg(rgb(0xc7fae9)),
                    )
            }),
        )
        .child(
            svg()
                .data(include_bytes!("../../../../assets/globe-mark.svg"))
                .size(size * 0.54)
                .text_color(rgb(0xd1ffed)),
        );
    let label = |text, number: AnyElement, active: bool| {
        div()
            .flex()
            .items_center()
            .gap(px(7.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .when(!active, |s| s.opacity(0.7))
            .child(
                div()
                    .size(px(22.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(0xffffff29))
                    .when(active, |s| s.bg(rgb(0xd1ffed)).text_color(rgb(0x1c3040)))
                    .child(number),
            )
            .child(text)
    };
    let accounts = step == Step::Accounts;
    // A tick for a step that was only passed would be a lie.
    let first = match ready && !accounts {
        true => glyph::CHECK.draw(px(16.), ui::STRONG).into_any_element(),
        false => "1".into_any_element(),
    };
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .child(mark)
        .child(
            div()
                .mt(width * 0.06)
                .text_size((width * 0.083).clamp(px(23.), px(42.)))
                .font_weight(FontWeight::SEMIBOLD)
                .debug_selector(|| "welcome-brand".into())
                .child("Welcome to Globe"),
        )
        .child(
            div()
                .mt(px(18.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(label("Accounts", first, accounts))
                .child(div().w(px(24.)).h(px(1.)).bg(rgba(0xffffff59)))
                .child(label("Projects", "2".into_any_element(), !accounts)),
        )
}
