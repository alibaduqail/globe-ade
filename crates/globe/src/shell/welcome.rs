use super::{Shell, settings::button};
use crate::{
    press::{Fixed, Press},
    theme::{Grain, Hue, Theme},
};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Accounts,
    Projects,
}

impl Shell {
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
        let theme = Theme {
            top: Hue::Lagoon,
            bottom: Hue::Iris,
            grain: Grain::default(),
        };
        let (title, height) = match step {
            Step::Accounts => ("AI subscriptions", px(486.)),
            Step::Projects => ("Import projects", px(656.)),
        };
        let heading = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .text_size(px(if compact { 22. } else { 27. }))
            .font_weight(FontWeight::SEMIBOLD)
            .child(title)
            .when(step == Step::Accounts || self.picker.is_some(), |s| {
                s.child(
                    action("welcome-refresh", "Refresh")
                        .acts_on(Fixed)
                        .on_click(cx.listener(move |this, _, _, cx| match step {
                            Step::Accounts => {
                                this.subscriptions.update(cx, |view, cx| view.refresh(cx))
                            }
                            Step::Projects => this.refresh_projects(cx),
                        })),
                )
            });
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
            .border_color(rgba(0xffffff1c))
            .bg(rgb(0x1b1b1f))
            .shadow_lg()
            .text_size(px(14.))
            .child(heading)
            .when_some(self.error, |s, message| {
                s.child(div().text_color(rgb(0xffbba3)).child(message))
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
                let next = div()
                    .id("welcome-next")
                    .debug_selector(|| "welcome-next".into())
                    .role(Role::Button)
                    .aria_label("Continue")
                    .cursor_pointer()
                    .rounded(px(9.))
                    .flex()
                    .items_center()
                    .text_size(px(14.))
                    .child("Continue  →")
                    .h(px(36.))
                    .px(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(0xd5cafc))
                    .text_color(rgb(0x231b34))
                    .hover(|s| s.bg(rgb(0xe4dcff)))
                    .acts_on(Fixed)
                    .on_click(
                        cx.listener(|this, _, w, cx| this.welcome_step(Step::Projects, w, cx)),
                    );
                let footer = footer
                    .text_size(px(13.))
                    .text_color(rgb(0xb9b7c5))
                    .child("You can sign in later in Settings.")
                    .child(next);
                (accounts.into_any_element(), footer)
            }
            Step::Projects => {
                let projects = match &self.picker {
                    Some(picker) => picker.view(cx),
                    None => div()
                        .flex_1()
                        .text_color(rgb(0xb5b4bf))
                        .child("Looking for local projects…"),
                };
                let back = action("welcome-back", "←  Back")
                    .bg(transparent_black())
                    .acts_on(Fixed)
                    .on_click(
                        cx.listener(|this, _, w, cx| this.welcome_step(Step::Accounts, w, cx)),
                    );
                let open = action("welcome-open", "Open folder…")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.choose_folder(w, cx)));
                let skip = action("welcome-skip", "Skip for now")
                    .bg(transparent_black())
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.finish_welcome(w, cx)));
                let footer = footer
                    .child(back)
                    .child(div().flex().gap(px(8.)).child(open).child(skip));
                (projects.into_any_element(), footer)
            }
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
                    .pr(margin)
                    .flex()
                    .items_center()
                    .child(brand(step, artwork))
                    .child(card.child(body).child(footer)),
            )
    }
}

fn action(id: &'static str, label: &'static str) -> Stateful<Div> {
    button(id, label)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label)
}

fn brand(step: Step, width: Pixels) -> Div {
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
    let label = |text, number, active: bool| {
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
                .child("Welcome to Globe"),
        )
        .child(
            div()
                .mt(px(18.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(label(
                    "Accounts",
                    if accounts { "1" } else { "✓" },
                    accounts,
                ))
                .child(div().w(px(24.)).h(px(1.)).bg(rgba(0xffffff59)))
                .child(label("Projects", "2", !accounts)),
        )
}
