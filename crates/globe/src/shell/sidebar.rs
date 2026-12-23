use super::{EXAMPLE, PRIMARY_KEY, Page, Shell, Theme, fit_sidebar, pane::reusable};
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn title_bar(&self, width: Pixels, ink: Rgba, cx: &mut Context<Self>) -> Div {
        // Beside three buttons, the name only fits once the sidebar is wide enough.
        let named = width >= px(264.);
        let brand = div()
            .debug_selector(|| "globe-brand".into())
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(15.))
            .line_height(px(24.))
            .font_weight(FontWeight::BOLD)
            .text_color(ink)
            .child(
                svg()
                    .debug_selector(|| "globe-symbol".into())
                    .data(include_bytes!("../../../../assets/globe-mark.svg"))
                    .size(px(18.))
                    .text_color(ink),
            )
            .when(named, |s| {
                s.child(
                    div()
                        .debug_selector(|| "globe-wordmark".into())
                        .relative()
                        .bottom(px(1.))
                        .child("globe"),
                )
            });
        let bar = div()
            .absolute()
            .top_0()
            .left_0()
            .w(width)
            .h(super::SIDEBAR_TOP)
            .pr(px(12.))
            .flex()
            .gap(px(2.))
            .items_center()
            .justify_end()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(brand),
            );
        if self.panel.is_some() {
            return bar.when(self.profile.is_none(), |bar| {
                bar.child(
                    super::settings::button("done", "Done")
                        .debug_selector(|| "done".into())
                        .px(px(9.))
                        .h(px(26.))
                        .bg(rgba(0xffffff26))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, w, cx| this.close_settings(w, cx))),
                )
            });
        }
        let control = |id: &'static str, label: &'static str, tip: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .aria_label(label)
                .tooltip(move |_, cx| cx.new(|_| SpaceTip(tip.into())).into())
                .w(px(24.))
                .h(px(28.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .text_color(rgba(0xffffffe6))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0xffffff22)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        let (label, tip) = if self.sidebar_collapsed {
            (
                "Show sidebar",
                if cfg!(target_os = "linux") {
                    "Show sidebar  Ctrl+S"
                } else {
                    "Show sidebar  ⌘S"
                },
            )
        } else {
            (
                "Hide sidebar",
                if cfg!(target_os = "linux") {
                    "Hide sidebar  Ctrl+S"
                } else {
                    "Hide sidebar  ⌘S"
                },
            )
        };
        let space = &self.spaces[self.active];
        let (graph, previous) = (space.page == Page::Graph, space.previous);
        bar.child(
            control(
                "settings",
                "Settings",
                if cfg!(target_os = "linux") {
                    "Settings  Ctrl+,"
                } else {
                    "Settings  ⌘,"
                },
            )
            .text_size(px(19.))
            .child(div().relative().bottom(px(1.)).child("⚙"))
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
        )
        .child(
            control(
                "graph-toggle",
                "Project graph",
                if graph {
                    "Back to thread"
                } else {
                    "Project graph"
                },
            )
            .aria_selected(graph)
            .when(graph, |s| s.bg(rgba(0xffffff26)))
            .child(
                svg()
                    .data(include_bytes!("../../../../assets/graph.svg"))
                    .size(px(19.))
                    .text_color(rgba(0xffffffe6)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show(if graph { previous } else { Page::Graph }, window, cx)
            })),
        )
        .child(
            control("toggle-sidebar", label, tip)
                .child(
                    svg()
                        .data(include_bytes!("../../../../assets/sidebar-toggle.svg"))
                        .size(px(19.))
                        .text_color(rgba(0xffffffe6)),
                )
                .on_click(cx.listener(|this, _, w, cx| this.toggle_sidebar(w, cx))),
        )
    }

    pub(super) fn sidebar_handle(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let dragging = self.sidebar_drag_offset.is_some();
        let motion = cx.listener(|_, _: &MouseMoveEvent, _, cx| {
            cx.stop_propagation();
            cx.notify();
        });
        let release = cx.listener(|this, e: &MouseUpEvent, window, cx| {
            if let Some(offset) = this.sidebar_drag_offset.take() {
                let viewport = window.viewport_size().width;
                let next = fit_sidebar(e.position.x - offset, viewport);
                if next != fit_sidebar(this.sidebar_width, viewport) {
                    this.sidebar_width = next;
                    this.save();
                }
                cx.stop_propagation();
                cx.notify();
            }
        });
        div()
            .debug_selector(|| "sidebar-handle".into())
            .absolute()
            .top_0()
            .left(width - px(4.))
            .w(px(8.))
            .h_full()
            .block_mouse_except_scroll()
            .cursor(CursorStyle::ResizeLeftRight)
            .border_l_2()
            .border_color(transparent_black())
            .hover(|s| s.border_color(rgba(0xffffff4d)))
            .when(dragging, |s| s.border_color(rgba(0xffffff70)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.sidebar_drag_offset = Some(e.position.x - width);
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        if dragging {
                            window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                            window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                                if phase == DispatchPhase::Capture && e.dragging() {
                                    motion(e, w, cx);
                                }
                            });
                        }
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                                release(e, w, cx);
                            }
                        });
                    },
                )
                .size_full(),
            )
    }

    /// The sidebar of one space, above the switcher.
    pub(super) fn sidebar(&self, index: usize, size: Size<Pixels>, window: &Window) -> Div {
        div()
            .debug_selector(|| "sidebar".into())
            .w(size.width)
            .h_full()
            .flex_shrink_0()
            .px(px(14.))
            .pt(super::SIDEBAR_TOP)
            .pb(px(4.))
            .text_size(px(14.))
            .child(reusable(&self.spaces[index].column, window))
    }

    pub(super) fn space_column(
        &mut self,
        pane: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(index) = self
            .spaces
            .iter()
            .position(|space| space.column.entity_id() == pane)
        else {
            return Empty.into_any_element();
        };
        let height = self.sidebar_size(window).height;
        let finder = self.finder.as_ref().filter(|_| index == self.active);
        let column = div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.space_header(index, finder.is_some(), cx))
            .when_some(self.error, |s, message| s.child(label(message)));
        let Some(finder) = finder else {
            return column
                .child(new_thread_row(cx))
                .child(self.thread_scroll(index, height, cx))
                .into_any_element();
        };
        column
            // The switcher and the title bar decide for themselves.
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if event.position.x >= this.sidebar_size(window).width {
                    this.close_finder(window, cx);
                }
            }))
            .child(self.finder_view(finder, cx))
            .into_any_element()
    }

    /// The name of the space, which opens the list of every space.
    fn space_header(&self, index: usize, open: bool, cx: &Context<Self>) -> Stateful<Div> {
        let name = self.spaces[index].project.name();
        div()
            .id("space-menu")
            .debug_selector(|| "space-menu".into())
            .role(Role::Button)
            .aria_label(format!("{name}, switch space"))
            .aria_expanded(open)
            .h(px(34.))
            .mb(px(7.))
            .px(px(10.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(9.))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(0xffffff15)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(name),
            )
            .child(
                svg()
                    .data(include_bytes!("../../../../assets/chevron.svg"))
                    .size(px(12.))
                    .flex_shrink_0()
                    .text_color(rgba(0xffffffb8))
                    .when(open, |s| {
                        s.with_transformation(Transformation::rotate(percentage(0.5)))
                    }),
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_finder(window, cx)))
    }

    /// The part of the sidebar that scrolls.
    fn thread_scroll(&self, index: usize, height: Pixels, cx: &mut Context<Self>) -> Stateful<Div> {
        let space = &self.spaces[index];
        let example = space.example.read(cx);
        let current = example.current;
        let titles = example.titles().collect::<Vec<_>>();
        let expanded = space.page == Page::Graph;
        let theme = space.project.theme;
        let show_prompts = space.shows_prompts(height);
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
                    .on_click(
                        cx.listener(|this, _, window, cx| this.show(Page::Example, window, cx)),
                    )
                    .child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(rgb(theme.bottom.colors().1)),
                    )
                    .child(div().truncate().child(EXAMPLE)),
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
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.jump(i, window, cx)),
                            )
                            .child(
                                div()
                                    .w(px(14.))
                                    .text_center()
                                    .text_size(px(11.))
                                    .text_color(rgba(0xffffffae))
                                    .child((i + 1).to_string()),
                            )
                            .child(div().truncate().child(title))
                    }),
                )
            })
    }
}

fn new_thread_row(cx: &Context<Shell>) -> Div {
    div()
        .flex()
        .gap(px(5.))
        .mb(px(9.))
        .flex_shrink_0()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .id("new-thread")
                .debug_selector(|| "new-thread".into())
                .role(Role::Button)
                .aria_label("New thread")
                .flex()
                .items_center()
                .gap(px(7.))
                .px(px(10.))
                .h(px(34.))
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
                        .child(format!("{PRIMARY_KEY}N")),
                ),
        )
        .child(
            div()
                .id("command-bar")
                .debug_selector(|| "command-bar".into())
                .role(Role::Button)
                .aria_label("Command bar")
                .rounded(px(9.))
                .bg(rgba(0xffffff14))
                .hover(|s| s.bg(rgba(0xffffff26)))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .w(px(40.))
                .text_size(px(12.))
                .child(format!("{PRIMARY_KEY}K"))
                .on_click(cx.listener(|this, _, w, cx| this.toggle_commands(w, cx))),
        )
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

pub(super) struct SpaceTip(pub(super) SharedString);

impl Render for SpaceTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded(px(8.))
            .px(px(10.))
            .py(px(6.))
            .bg(rgb(0x292731))
            .max_w(px(420.))
            .truncate()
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
