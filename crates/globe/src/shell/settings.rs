//! Settings replace the workspace temporarily. Keep each space's active page,
//! selection and scroll position alive when switching sections or closing.
use super::{CARD_INSET, Page, Shell, Theme, imports::Picker};
use crate::{
    discovery::{self, Discovery},
    icon::Icon,
    press::{Fixed, Press},
    spaces::Swipe,
    theme::HUES,
};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Appearance,
    Spaces,
    Import,
    Subscriptions,
    Phone,
}

impl Panel {
    /// `connect` is whether this build has Globe Connect.
    fn title(self, connect: bool) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Spaces => "Spaces",
            Self::Import => "Import projects",
            Self::Subscriptions => "AI subscriptions",
            Self::Phone if connect => "Phones and computers",
            Self::Phone => "Phone access",
        }
    }
}

pub(super) fn button(id: impl Into<ElementId>, name: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .px(px(12.))
        .h(px(30.))
        .rounded(px(8.))
        .bg(rgba(0xffffff12))
        .text_size(px(13.))
        .text_color(rgb(0xf2f1f7))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0xffffff22)))
        .child(name.into())
}

impl Shell {
    pub(super) fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_read(cx);
        if self.profile.is_some()
            || self.commands.is_some()
            || self.finder.is_some()
            || self.asking.read(cx).is_open()
        {
            return;
        }
        let space = &self.spaces[self.active];
        if self.panel.is_none()
            && space.page == Page::Chat
            && !space.threads[space.selected].read(cx).summary().archived
        {
            space.threads[space.selected].update(cx, |chat, cx| {
                chat.draft_focus(window, cx).focus(window, cx);
            });
        } else {
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel.is_none() {
            self.spaces[self.active].graph.update(cx, |g, _| g.stop());
            self.slide = None;
            self.peek = None;
            self.finder = None;
            self.swipe = Swipe::default();
            self.panel = Some(Panel::Appearance);
            self.focus_page(window, cx);
            cx.notify();
        }
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.phone.update(cx, |phone, cx| phone.cancel_pairing(cx));
        self.connect.update(cx, |connect, cx| connect.close(cx));
        self.dial.cancel();
        self.scan = None;
        self.picker = None;
        self.profile = None;
        self.panel = None;
        self.focus_page(window, cx);
        cx.notify();
    }

    pub(super) fn select_panel(
        &mut self,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel == Some(panel) && self.profile.is_none() {
            return;
        }
        self.dial.cancel();
        self.scan = None;
        self.picker = None;
        self.profile = None;
        if self.panel == Some(Panel::Phone) {
            self.phone.update(cx, |phone, cx| phone.cancel_pairing(cx));
            self.connect.update(cx, |connect, cx| connect.close(cx));
        }
        self.panel = Some(panel);
        self.focus_page(window, cx);
        if panel == Panel::Phone {
            self.phone.update(cx, |phone, cx| phone.check(cx));
        } else if panel == Panel::Subscriptions {
            self.subscriptions.update(cx, |view, cx| view.refresh(cx));
        } else if panel == Panel::Import {
            self.refresh_projects(cx);
        }
        cx.notify();
    }

    pub(super) fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        self.picker = None;
        if !cx.background_executor().is_test() {
            self.scan = Some(cx.spawn(async move |this, cx| {
                let data = cx.background_spawn(async { discovery::discover() }).await;
                let _ = this.update(cx, |shell, cx| shell.show_projects(data, cx));
            }));
        }
        cx.notify();
    }

    pub(super) fn show_projects(&mut self, data: Discovery, cx: &mut Context<Self>) {
        let existing = if self.placeholder {
            vec![]
        } else {
            self.spaces
                .iter()
                .map(|space| space.project.root.clone())
                .collect()
        };
        self.picker = Some(Picker::new(data, existing));
        cx.notify();
    }

    fn navigation(&self, panel: Panel, width: Pixels, cx: &mut Context<Self>) -> Div {
        let project = &self.spaces[self.active].project;
        let connect = self.connect.read(cx).is_set_up();
        div()
            .debug_selector(|| "sidebar".into())
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .px(px(14.))
            .pt(super::SIDEBAR_TOP)
            .pb(px(18.))
            .gap(px(4.))
            .child(
                div()
                    .px(px(10.))
                    .mb(px(4.))
                    .text_size(px(12.))
                    .text_color(rgba(0xffffffc7))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Settings"),
            )
            .children(
                [
                    (Panel::Appearance, "appearance", "◐"),
                    (Panel::Spaces, "spaces", "❖"),
                    (Panel::Import, "import-projects", "↓"),
                    (Panel::Subscriptions, "subscriptions", "✦"),
                    (Panel::Phone, "phone", "▣"),
                ]
                .into_iter()
                .map(|(item, id, icon)| {
                    div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .role(Role::Button)
                        .aria_label(item.title(connect))
                        .tab_index(0)
                        .focus_visible(|s| s.bg(rgba(0xffffff22)))
                        .h(px(39.))
                        .rounded(px(10.))
                        .px(px(11.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(0xffffff14)))
                        .when(item == panel, |s| {
                            s.bg(rgba(0xffffff28)).font_weight(FontWeight::MEDIUM)
                        })
                        .child(
                            div()
                                .w(px(20.))
                                .text_size(px(19.))
                                .text_center()
                                .child(icon),
                        )
                        .child(item.title(connect))
                        .acts_on(Fixed)
                        .on_click(cx.listener(move |this, _, w, cx| this.select_panel(item, w, cx)))
                }),
            )
            .child(div().flex_1())
            .child(
                div()
                    .px(px(10.))
                    .text_color(rgba(0xffffffb5))
                    .text_size(px(12.))
                    .child("Active space"),
            )
            .child(
                div()
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(project.emblem(24.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(project.name()),
                    ),
            )
    }

    pub(super) fn settings_view(
        &self,
        panel: Panel,
        viewport: Size<Pixels>,
        sidebar_width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.dial.preview(self.spaces[self.active].project.theme);
        let card_width = viewport.width - sidebar_width - CARD_INSET;
        let compact = card_width < px(643.) || viewport.height < px(640.);
        let title = if self.profile.is_some() {
            "Space profile"
        } else {
            panel.title(self.connect.read(cx).is_set_up())
        };
        let mut heading = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(if compact { 22. } else { 27. }))
                    .child(title),
            );
        let body = match panel {
            Panel::Appearance => {
                heading = heading.when(!self.spaces[self.active].is_elsewhere(), |heading| {
                    heading.child(
                        button("reset-theme", "Reset theme")
                            .debug_selector(|| "reset-theme".into())
                            .acts_on(self.spaces[self.active].id())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_theme(Theme::for_space(this.active), cx)
                            })),
                    )
                });
                self.appearance(theme, compact, cx)
            }
            Panel::Spaces => {
                if let Some(editor) = &self.profile {
                    editor.view(&self.spaces[self.active].project, cx)
                } else {
                    heading = heading.child(
                        button("add-space", "+ Project")
                            .debug_selector(|| "add-space".into())
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, w, cx| this.choose_folder(w, cx))),
                    );
                    self.space_list(cx)
                }
            }
            Panel::Import => {
                if let Some(picker) = &self.picker {
                    heading = heading.child(
                        button("refresh-projects", "Refresh")
                            .debug_selector(|| "refresh-projects".into())
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_projects(cx))),
                    );
                    picker.view(cx)
                } else {
                    div()
                        .text_color(rgb(0xb5b4bf))
                        .child("Looking for local projects…")
                }
            }
            Panel::Subscriptions => {
                heading = heading.child(
                    button("refresh", "Refresh")
                        .debug_selector(|| "refresh".into())
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.subscriptions.update(cx, |view, cx| view.refresh(cx));
                        })),
                );
                div().w_full().child(self.subscriptions.clone())
            }
            // Nobody sees a way that isn't there yet.
            Panel::Phone if !self.connect.read(cx).is_set_up() => {
                div().w_full().child(self.phone.clone())
            }
            Panel::Phone => div().w_full().child(self.connect.clone()),
        };
        let content = div()
            .w_full()
            .when(panel == Panel::Import, |s| s.h_full())
            .max_w(px(if self.profile.is_some() { 480. } else { 668. }))
            .flex()
            .flex_col()
            .gap(px(if compact { 18. } else { 27. }))
            .child(heading)
            .when_some(self.error, |s, message| {
                s.child(div().text_color(rgb(0xffbba3)).child(message))
            })
            .child(body);
        let section = div()
            .id(title)
            .debug_selector(|| "settings-panel".into())
            .size_full()
            .when(panel != Panel::Import, |s| s.overflow_y_scroll())
            .px(px(if compact { 24. } else { 40. }))
            .py(px(if compact { 26. } else { 52. }))
            .child(
                div()
                    .w_full()
                    .when(panel == Panel::Import, |s| s.h_full())
                    .flex()
                    .justify_center()
                    .child(content),
            );
        div()
            .size_full()
            .relative()
            .text_size(px(14.))
            .child(theme.backdrop(&self.grain, Some(sidebar_width)))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .child(self.navigation(panel, sidebar_width, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .py(CARD_INSET)
                            .pr(CARD_INSET)
                            .child(
                                div()
                                    .size_full()
                                    .bg(rgb(0x1b1b1f))
                                    .rounded(px(12.))
                                    .shadow_lg()
                                    .overflow_hidden()
                                    .child(section),
                            ),
                    ),
            )
    }

    /// The place next to `index` in the order of this computer's spaces, unless
    /// it's at the end.
    fn beside(&self, index: usize, direction: isize) -> Option<usize> {
        let to = index.checked_add_signed(direction)?;
        (to < self.own_spaces()).then_some(to)
    }

    fn move_space(&mut self, space: EntityId, direction: isize, cx: &mut Context<Self>) {
        let Some(from) = self.find(space) else { return };
        let Some(to) = self.beside(from, direction) else {
            return;
        };
        self.spaces.swap(from, to);
        if self.active == from {
            self.active = to;
        } else if self.active == to {
            self.active = from;
        }
        self.save();
        cx.notify();
    }

    fn space_list(&self, cx: &mut Context<Self>) -> Div {
        let instructions = "Use the arrows to change swipe order. Removing a space keeps its folder and files on this computer.";
        let own = self.own_spaces();
        let rows = self.spaces[..own].iter().enumerate().map(|(index, space)| {
            let project = &space.project;
            let active = index == self.active;
            let path = project.root.to_string_lossy().replace(['\n', '\r'], " ");
            let info = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .gap(px(7.))
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(project.name()),
                        )
                        .when(active, |s| {
                            s.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(rgb(0xc1b4f3))
                                    .child("Active"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .truncate()
                        .text_color(rgb(0xd0ceda))
                        .child(crate::models::name(&project.profile.model, cx)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .truncate()
                        .text_ellipsis_start()
                        .text_color(rgb(0xaaa9b5))
                        .child(path),
                );

            let arrow = |id: &'static str, label, direction: isize| {
                let target = self.beside(index, direction);
                button((id, index), label)
                    .debug_selector(move || format!("{id}-{index}"))
                    .role(Role::Button)
                    .aria_label(format!(
                        "Move {} {}",
                        project.name(),
                        if direction < 0 { "up" } else { "down" }
                    ))
                    .w(px(26.))
                    .px_0()
                    .text_size(px(15.))
                    .when(target.is_none(), |s| s.opacity(0.3).cursor_default())
                    .when(target.is_some(), |s| {
                        s.acts_on(space.id()).on_click(
                            cx.listener(move |this, id, _, cx| this.move_space(*id, direction, cx)),
                        )
                    })
            };
            let mut controls = div().flex().items_center().gap(px(5.));
            if own > 1 {
                controls =
                    controls
                        .child(arrow("space-up", "↑", -1))
                        .child(arrow("space-down", "↓", 1));
            }
            if active {
                controls = controls
                    .child(
                        button("edit-profile", "Edit")
                            .debug_selector(|| "edit-profile".into())
                            .acts_on(space.id())
                            .on_click(cx.listener(|this, _, w, cx| this.open_profile(w, cx))),
                    )
                    .when(own > 1, |s| {
                        s.child(
                            button("remove", "Remove")
                                .debug_selector(|| "remove".into())
                                .text_color(rgb(0xffb6b0))
                                .acts_on(space.id())
                                .on_click(cx.listener(|this, _, w, cx| this.remove(w, cx))),
                        )
                    })
            } else {
                controls = controls.child(
                    button(("activate", index), "Switch")
                        .debug_selector(move || format!("activate-{index}"))
                        .acts_on(space.id())
                        .on_click(cx.listener(|this, id, w, cx| {
                            if let Some(i) = this.find(*id) {
                                this.switch(i, w, cx);
                            }
                        })),
                )
            }
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(10.))
                .py(px(13.))
                .border_b_1()
                .border_color(rgba(0xffffff14))
                .child(project.emblem(36.))
                .child(info)
                .child(controls)
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .line_height(px(20.))
                    .text_color(rgb(0xb5b4bf))
                    .mb(px(8.))
                    .child(instructions),
            )
            .children(rows)
            .when(!self.others.computers.is_empty(), |list| {
                list.child(
                    div()
                        .debug_selector(|| "elsewhere-note".into())
                        .line_height(px(20.))
                        .text_color(rgb(0xb5b4bf))
                        .mt(px(16.))
                        .child(
                            "Spaces of your other computers are changed there. You find them \
                             in the list below the name of the space.",
                        ),
                )
            })
    }

    fn appearance(&self, theme: Theme, compact: bool, cx: &mut Context<Self>) -> Div {
        let project = &self.spaces[self.active].project;
        let h = if compact { 118. } else { 192. };
        let preview = div()
            .relative()
            .w_full()
            .h(px(h))
            .rounded(px(16.))
            .overflow_hidden()
            .bg(rgb(0x282733))
            .child(theme.backdrop(&self.grain, None))
            .child(horizon())
            .child(
                div()
                    .absolute()
                    .left(px(22.))
                    .bottom(px(19.))
                    .max_w(relative(0.57))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgba(0xffffffe0))
                            .child("Current space"),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(if compact { 20. } else { 24. }))
                            .child(project.name()),
                    ),
            );
        let mut controls = div()
            .w_full()
            .flex()
            .flex_col()
            .child(preview)
            .child(div().h(px(12.)));
        let place = self.spaces[self.active].computer_name(cx);
        let hues = [("Top", theme.top), ("Bottom", theme.bottom)];
        for (name, selected) in hues.into_iter().filter(|_| place.is_none()) {
            controls = controls.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(if compact { 59. } else { 72. }))
                    .border_b_1()
                    .border_color(rgba(0xffffff16))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("{name} color")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(if compact { 5. } else { 10. }))
                            .items_center()
                            .children(HUES.into_iter().enumerate().map(|(i, hue)| {
                                let color = rgb(hue.colors().1);
                                div()
                                    .id((name, i))
                                    .debug_selector(move || format!("{name}-{i}"))
                                    .cursor_pointer()
                                    .size(px(if compact { 29. } else { 36. }))
                                    .rounded_full()
                                    .p(px(3.5))
                                    .border_2()
                                    .border_color(transparent_black())
                                    .hover(|s| s.border_color(rgba(0xffffff55)))
                                    .when(hue == selected, |s| s.border_color(color))
                                    .child(div().size_full().rounded_full().bg(color))
                                    .acts_on(self.spaces[self.active].id())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut next = this.spaces[this.active].project.theme;
                                        if name == "Top" {
                                            next.top = hue;
                                        } else {
                                            next.bottom = hue;
                                        }
                                        this.set_theme(next, cx);
                                    }))
                            })),
                    ),
            );
        }
        controls
            .map(|view| match place {
                Some(computer) => view.child(
                    div()
                        .debug_selector(|| "elsewhere-colors".into())
                        .py(px(16.))
                        .text_color(rgb(0xb5b4bf))
                        .child(format!(
                            "You choose the colors of this space on {computer}."
                        )),
                ),
                None => view.child(self.dither_control(theme, compact, cx)),
            })
            .when(!cfg!(target_os = "linux"), |view| {
                view.child(self.icon_picker(compact, cx))
            })
    }

    fn icon_picker(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let icons = Icon::ALL.into_iter().enumerate().map(|(index, icon)| {
            let selected = self.icon == icon;
            div()
                .id(("app-icon", index))
                .debug_selector(move || format!("app-icon-{index}"))
                .role(Role::Button)
                .aria_label(icon.name())
                .aria_selected(selected)
                .cursor_pointer()
                .flex_1()
                .min_w_0()
                .aspect_square()
                .rounded(px(if compact { 9. } else { 14. }))
                .border_2()
                .border_color(transparent_black())
                .when(!selected, |s| s.hover(|s| s.border_color(rgba(0xffffff55))))
                .when(selected, |s| s.border_color(rgb(0xffffff)))
                .child(img(icon.preview()).size_full())
                .acts_on(Fixed)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.icon = icon;
                    if !cx.background_executor().is_test() {
                        icon.apply();
                    }
                    this.save();
                    cx.notify();
                }))
        });
        div()
            .w_full()
            .mt(px(12.))
            .border_t_1()
            .border_color(rgba(0xffffff16))
            .pt(px(16.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::MEDIUM).child("App icon"))
                    .child(div().text_color(rgba(0xffffffaa)).child(self.icon.name())),
            )
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .gap(px(if compact { 2. } else { 4. }))
                    .children(icons),
            )
    }
}

// A wireframe horizon lets the preview show contrast against the space's
// actual two-color background and dither, without drawing a second file graph.
fn horizon() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            let radius = f32::from(bounds.size.height) * 0.94;
            let center = bounds.bottom_right() - point(px(radius * 0.68), px(radius * 0.14));
            let at = |x: f32, y: f32| {
                center
                    + point(
                        px((x * 0.91 + y * 0.41) * radius),
                        px((y * 0.91 - x * 0.41) * radius),
                    )
            };
            let mut path = PathBuilder::stroke(px(0.85));
            for i in -5..=5 {
                let y = (i as f32 * 0.26).sin();
                let r = (1. - y * y).sqrt();
                path.move_to(at(-r, y));
                path.curve_to(at(r, y), at(0., y * 0.72));
            }
            for i in -6..=6 {
                let x = (i as f32 * std::f32::consts::PI / 12.).sin();
                path.move_to(at(0., -1.));
                path.cubic_bezier_to(at(x, 0.), at(x * 0.55, -1.), at(x, -0.55));
                path.cubic_bezier_to(at(0., 1.), at(x, 0.55), at(x * 0.55, 1.));
            }
            if let Ok(mesh) = path.build() {
                window.paint_path(mesh, rgba(0xfff7ff55));
            }
            // GPUI clips canvas children to a rectangle. Round the four corners
            // after painting the gradient, texture and globe together.
            window.paint_quad(
                outline(bounds.dilate(px(16.)), rgb(0x1b1b1f), BorderStyle::Solid)
                    .border_widths(px(16.))
                    .corner_radii(px(32.)),
            );
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
