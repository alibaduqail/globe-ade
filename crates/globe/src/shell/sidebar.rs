use super::{EXAMPLE, Page, SIDEBAR_WIDTH, Shell, Theme};
use gpui::{prelude::*, *};

impl Shell {
    fn switcher(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let start = index
            .saturating_sub(3)
            .min(self.spaces.len().saturating_sub(7));
        div()
            .h(px(36.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("prev-space")
                    .debug_selector(|| "prev-space".into())
                    .w(px(24.))
                    .text_center()
                    .text_size(px(20.))
                    .child("‹")
                    .when(index > 0, |s| {
                        s.cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch(index - 1, window, cx)
                            }))
                    })
                    .when(index == 0, |s| s.opacity(0.35)),
            )
            .child(
                div().flex().items_center().children(
                    self.spaces
                        .iter()
                        .enumerate()
                        .skip(start)
                        .take(7)
                        .map(|(i, space)| {
                            let theme = space.project.theme;
                            let name = SharedString::from(space.project.name());
                            div()
                                .id(("space", i))
                                .debug_selector(move || format!("space-{i}"))
                                .tooltip(move |_, cx| cx.new(|_| SpaceTip(name.clone())).into())
                                .w(px(24.))
                                .h(px(30.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .child(
                                    div()
                                        .size(px(if index == i { 16. } else { 11. }))
                                        .rounded_full()
                                        .bg(linear_gradient(
                                            135.,
                                            linear_color_stop(rgb(theme.top.colors().1), 0.),
                                            linear_color_stop(rgb(theme.bottom.colors().1), 1.),
                                        ))
                                        .when(i == index, |s| s.border_2().border_color(white())),
                                )
                                .on_click(cx.listener(move |this, _, w, cx| this.switch(i, w, cx)))
                        }),
                ),
            )
            .child(
                div()
                    .id("next-space")
                    .debug_selector(|| "next-space".into())
                    .w(px(24.))
                    .text_center()
                    .text_size(px(20.))
                    .child("›")
                    .when(index + 1 < self.spaces.len(), |s| {
                        s.cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch(index + 1, window, cx)
                            }))
                    })
                    .when(index + 1 == self.spaces.len(), |s| s.opacity(0.35)),
            )
    }
    pub(super) fn sidebar(&self, index: usize, height: Pixels, cx: &mut Context<Self>) -> Div {
        let space = &self.spaces[index];
        let example = space.example.read(cx);
        let current = example.current;
        let titles = example.titles().collect::<Vec<_>>();
        let expanded = space.page == Page::Graph;
        let previous = space.previous;
        let theme = space.project.theme;
        let show_prompts = space.page == Page::Example && height > px(680.);
        let settings_button = div()
            .id("settings")
            .debug_selector(|| "settings".into())
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(12.))
            .px(px(9.))
            .h(px(27.))
            .rounded(px(8.))
            .cursor_pointer()
            .bg(rgba(0xffffff14))
            .hover(|s| s.bg(rgba(0xffffff29)))
            .child(div().text_size(px(16.)).child("⚙"))
            .child("Settings")
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)));
        div()
            .debug_selector(|| "sidebar".into())
            .w(SIDEBAR_WIDTH)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .px(px(14.))
            .pt(super::SIDEBAR_TOP)
            .pb(px(10.))
            .text_size(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .px(px(8.))
                    .mb(px(19.))
                    .child(globe_mark())
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(23.))
                            .child("globe"),
                    )
                    .child(div().flex_1())
                    .child(settings_button),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(9.))
                    .mb(px(15.))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child(space.project.name()),
                    )
                    .child(
                        div()
                            .id("open-folder")
                            .debug_selector(|| "open-folder".into())
                            .text_size(px(12.))
                            .text_color(rgba(0xffffffd9))
                            .cursor_pointer()
                            .hover(|s| s.text_color(white()))
                            .on_click(cx.listener(Self::add))
                            .child("+ Project"),
                    ),
            )
            .when_some(self.error, |s, message| s.child(label(message)))
            .child(
                div()
                    .id("new-thread")
                    .debug_selector(|| "new-thread".into())
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .px(px(10.))
                    .h(px(34.))
                    .flex_shrink_0()
                    .mb(px(9.))
                    .rounded(px(9.))
                    .bg(rgba(0xffffff14))
                    .hover(|s| s.bg(rgba(0xffffff26)))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, w, cx| this.new_thread(w, cx)))
                    .child(div().text_size(px(18.)).child("+"))
                    .child("New thread")
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_color(rgba(0xffffffad))
                            .text_size(px(12.))
                            .child("⌘N"),
                    ),
            )
            .child(
                div()
                    .id("thread-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.thread_list(index, cx))
                    .child(label("Example session"))
                    .child(
                        div()
                            .id("example")
                            .debug_selector(|| "example".into())
                            .h(px(36.))
                            .px(px(11.))
                            .rounded(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(0xffffff18)))
                            .when(space.page == Page::Example, |s| s.bg(rgba(0xffffff26)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show(Page::Example, window, cx)
                            }))
                            .child(
                                div()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(rgb(theme.bottom.colors().1)),
                            )
                            .child(EXAMPLE),
                    )
                    .when(expanded, |s| s.child(graph_key(theme, height < px(590.))))
                    .when(show_prompts, |s| {
                        s.child(div().h(px(18.))).child(label("Prompts")).children(
                            titles.into_iter().enumerate().map(|(i, title)| {
                                div()
                                    .id(("prompt", i))
                                    .debug_selector(move || format!("prompt-{i}"))
                                    .h(px(31.))
                                    .px(px(10.))
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .text_color(rgba(0xffffffce))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgba(0xffffff14)))
                                    .when(i == current, |s| {
                                        s.bg(rgba(0xffffff15))
                                            .text_color(white())
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.jump(i, window, cx)
                                    }))
                                    .child(
                                        div()
                                            .w(px(14.))
                                            .text_center()
                                            .text_size(px(11.))
                                            .text_color(rgba(0xffffffae))
                                            .child((i + 1).to_string()),
                                    )
                                    .child(title)
                            }),
                        )
                    }),
            )
            .child(
                div()
                    .id("graph-preview")
                    .debug_selector(|| "graph-preview".into())
                    .w_full()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .h(if expanded {
                        px(36.)
                    } else {
                        (height - px(if show_prompts { 558. } else { 390. }))
                            .clamp(px(95.), px(296.))
                    })
                    .rounded(px(12.))
                    .cursor_pointer()
                    .when(expanded, |s| s.bg(rgba(0xffffff24)))
                    .hover(|s| s.bg(rgba(0xffffff10)))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.show(if expanded { previous } else { Page::Graph }, w, cx)
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(33.))
                            .flex_shrink_0()
                            .px(px(10.))
                            .text_color(rgba(0xffffffdc))
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Project graph")
                            .child(div().flex_1())
                            .child(if expanded { "↙" } else { "↗" }),
                    )
                    .when(!expanded, |s| {
                        s.child(
                            div().flex_1().min_h_0().child(
                                space
                                    .graph
                                    .clone()
                                    .cached(StyleRefinement::default().size_full()),
                            ),
                        )
                    }),
            )
            .child(self.switcher(index, cx))
    }
}
fn label(name: &'static str) -> Div {
    div()
        .px(px(10.))
        .pb(px(6.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgba(0xffffffc8))
        .child(name)
}

pub(super) fn globe_mark() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            let mut path = PathBuilder::stroke(px(1.5));
            let p = |x: f32, y: f32| {
                bounds.center() + point(px(x * 0.9 + y * 0.436), px(y * 0.9 - x * 0.436))
            };
            for radius in [12., 5.6] {
                path.move_to(p(0., -12.));
                for sign in [1., -1.] {
                    let side = radius * sign;
                    path.cubic_bezier_to(
                        p(side, 0.),
                        p(0.55 * side, -12. * sign),
                        p(side, -6.6 * sign),
                    );
                    path.cubic_bezier_to(
                        p(0., 12. * sign),
                        p(side, 6.6 * sign),
                        p(0.55 * side, 12. * sign),
                    );
                }
            }
            for y in [-7., 0., 7.] {
                let x = if y == 0. { 12. } else { 9.7 };
                path.move_to(p(-x, y));
                path.curve_to(p(x, y), p(0., y * 0.6));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, gpui::white());
            }
        },
    )
    .size(px(27.))
}

struct SpaceTip(SharedString);

impl Render for SpaceTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded(px(8.))
            .px(px(10.))
            .py(px(6.))
            .bg(rgb(0x292731))
            .text_color(white())
            .font_family(".SystemUIFont")
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

fn graph_key(theme: Theme, compact: bool) -> Div {
    let warm = rgb(theme.top.colors().1);
    let cool = rgb(theme.bottom.colors().1);
    let entry = |glyph: Div, title: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(9.))
            .text_size(px(13.))
            .text_color(rgba(0xffffffde))
            .child(div().w(px(15.)).flex().justify_center().child(glyph))
            .child(title)
    };
    div()
        .flex()
        .flex_col()
        .gap(px(if compact { 2. } else { 9. }))
        .mt(px(if compact { 10. } else { 24. }))
        .child(label("Graph key"))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(if compact { 5. } else { 12. }))
                .pl(px(11.))
                .child(entry(
                    div().rounded_full().size(px(9.)).bg(warm),
                    "Multiple links",
                ))
                .child(entry(
                    div().rounded_full().size(px(7.)).bg(cool),
                    "One link",
                ))
                .child(entry(
                    div().rounded_full().size(px(6.)).bg(white()),
                    "Unlinked file",
                ))
                .child(entry(
                    div()
                        .rounded_full()
                        .size(px(9.))
                        .border_2()
                        .border_color(cool),
                    "Folder",
                ))
                .child(entry(div().w_full().h(px(2.)).bg(cool), "File reference"))
                .child(entry(
                    div().w_full().h(px(1.)).bg(rgba(0xffffff87)),
                    "Folder membership",
                )),
        )
}
