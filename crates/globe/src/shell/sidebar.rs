use super::{EXAMPLE, Page, Shell, Theme, fit_sidebar, pane::reusable};
use gpui::{prelude::*, *};

#[cfg(target_os = "linux")]
const PRIMARY_KEY: &str = "Ctrl+";
#[cfg(not(target_os = "linux"))]
const PRIMARY_KEY: &str = "⌘";

impl Shell {
    pub(super) fn title_bar(&self, width: Pixels, ink: Rgba, cx: &mut Context<Self>) -> Div {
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
            .child(
                div()
                    .debug_selector(|| "globe-wordmark".into())
                    .relative()
                    .bottom(px(1.))
                    .child("globe"),
            );
        let bar = div()
            .absolute()
            .top_0()
            .left_0()
            .w(width)
            .h(super::SIDEBAR_TOP)
            .pr(px(16.))
            .flex()
            .gap(px(10.))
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
            control("toggle-sidebar", label, tip)
                .child(
                    svg()
                        .data(include_bytes!("../../../../assets/sidebar-toggle.svg"))
                        .size(px(19.))
                        .text_color(rgba(0xffffffe6)),
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))),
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

    pub(super) fn switcher(
        &mut self,
        _: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let index = self.active;
        let width = self.sidebar_size(window).width;
        let capacity = (f32::from(width - px(28.) - px(48.)) / 34.) as usize;
        self.switcher_start = self.switcher_start.clamp(
            (index + 1).saturating_sub(capacity),
            index.min(self.spaces.len().saturating_sub(capacity)),
        );
        let arrow = |id: &'static str, label, glyph: &'static str, target: Option<usize>| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .aria_label(label)
                .w(px(24.))
                .h(px(30.))
                .rounded(px(8.))
                .text_center()
                .text_size(px(20.))
                .child(glyph)
                .when_some(target, |s, to| {
                    s.cursor_pointer()
                        .hover(|s| s.bg(rgba(0xffffff14)))
                        .on_click(cx.listener(move |this, _, w, cx| this.switch(to, w, cx)))
                })
                .when(target.is_none(), |s| s.opacity(0.35))
        };
        let spaces = self
            .spaces
            .iter()
            .enumerate()
            .skip(self.switcher_start)
            .take(capacity)
            .map(|(i, space)| {
                let selected = index == i;
                let symbol = space.project.symbol();
                let mut tip = space.project.name();
                let mut status = None;
                for chat in &space.threads {
                    let chat = chat.read(cx);
                    if chat.archived() {
                        continue;
                    }
                    if chat.needs_attention() {
                        status = Some(("Needs attention", 0xffcc81));
                        break;
                    }
                    if chat.busy() {
                        status = Some(("Running", 0x9ed6ff));
                    }
                }
                if let Some((label, _)) = status {
                    tip.push_str(&format!(" · {label}"));
                }
                if selected {
                    tip.push_str(" · Edit profile");
                } else if i < 9 {
                    tip.push_str(&format!("  {PRIMARY_KEY}{}", i + 1));
                }
                let tip = SharedString::from(tip);
                div()
                    .id(("space", i))
                    .debug_selector(move || format!("space-{i}"))
                    .role(Role::Button)
                    .aria_selected(selected)
                    .aria_label(tip.clone())
                    .tooltip(move |_, cx| cx.new(|_| SpaceTip(tip.clone())).into())
                    .size(px(34.))
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(if symbol.chars().count() == 1 {
                        17.
                    } else {
                        13.
                    }))
                    .text_color(rgba(0xffffffc9))
                    .when(selected, |s| s.bg(rgba(0xffffff26)).text_color(white()))
                    .hover(|s| s.bg(rgba(0xffffff32)).text_color(white()))
                    .child(symbol)
                    .when_some(status, |s, (_, color)| {
                        s.child(
                            div()
                                .debug_selector(move || format!("space-status-{i}"))
                                .absolute()
                                .top(px(1.))
                                .right(px(1.))
                                .size(px(10.))
                                .rounded_full()
                                .border_2()
                                .border_color(rgb(0x272032))
                                .bg(rgb(color)),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.active == i {
                            this.open_profile(window, cx);
                        } else {
                            this.switch(i, window, cx);
                        }
                    }))
            });
        div()
            .size_full()
            .px(px(14.))
            .flex()
            .items_center()
            .justify_between()
            .child(arrow(
                "prev-space",
                "Previous space",
                "‹",
                index.checked_sub(1),
            ))
            .child(div().flex().items_center().children(spaces))
            .child(arrow(
                "next-space",
                "Next space",
                "›",
                (index + 1 < self.spaces.len()).then_some(index + 1),
            ))
            .into_any_element()
    }

    pub(super) fn sidebar(
        &self,
        index: usize,
        size: Size<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let height = size.height;
        let space = &self.spaces[index];
        let expanded = space.page == Page::Graph;
        let previous = space.previous;
        let show_prompts = space.shows_prompts(height);
        div()
            .debug_selector(|| "sidebar".into())
            .w(size.width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .px(px(14.))
            .pt(super::SIDEBAR_TOP)
            .text_size(px(14.))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(reusable(&space.column, window)),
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
    }

    /// The sidebar of one space, down to the graph preview.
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
        let size = self.sidebar_size(window);
        let narrow = size.width < px(250.);
        let space = &self.spaces[index];
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .mb(px(9.))
                    .gap(px(4.))
                    .child(
                        div()
                            .id("profile")
                            .debug_selector(|| "profile".into())
                            .role(Role::Button)
                            .aria_label(format!("Edit {} space profile", space.project.name()))
                            .tooltip(|_, cx| {
                                cx.new(|_| {
                                    SpaceTip(
                                        if cfg!(target_os = "linux") {
                                            "Edit space profile  Ctrl+Shift+,"
                                        } else {
                                            "Edit space profile  ⇧⌘,"
                                        }
                                        .into(),
                                    )
                                })
                                .into()
                            })
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(6.))
                            .h(px(48.))
                            .rounded(px(10.))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(0xffffff15)))
                            .child(space.project.emblem(31.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(15.))
                                            .child(space.project.name()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(rgba(0xffffffcd))
                                            .child(space.project.profile.model.label()),
                                    ),
                            )
                            .child(div().text_color(rgba(0xffffffcd)).child("›"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_profile(window, cx)),
                            ),
                    )
                    .child(
                        div()
                            .id("open-folder")
                            .debug_selector(|| "open-folder".into())
                            .role(Role::Button)
                            .aria_label("Add project")
                            .flex_shrink_0()
                            .h(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(5.))
                            .rounded(px(8.))
                            .text_size(px(12.))
                            .text_color(rgba(0xffffffd9))
                            .cursor_pointer()
                            .when(narrow, |s| {
                                s.w(px(30.))
                                    .text_size(px(19.))
                                    .bg(rgba(0xffffff10))
                                    .tooltip(|_, cx| {
                                        cx.new(|_| SpaceTip("Add project".into())).into()
                                    })
                            })
                            .hover(|s| s.text_color(white()).bg(rgba(0xffffff14)))
                            .on_click(cx.listener(Self::add))
                            .child(if narrow { "+" } else { "+ Project" }),
                    ),
            )
            .when_some(self.error, |s, message| s.child(label(message)))
            .child(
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
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .px(px(10.))
                            .h(px(34.))
                            .flex_shrink_0()
                            .rounded(px(9.))
                            .bg(rgba(0xffffff14))
                            .hover(|s| s.bg(rgba(0xffffff26)))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, w, cx| this.new_thread(w, cx)))
                            .child(div().text_size(px(18.)).child("+"))
                            .child("New thread")
                            .child(div().flex_1())
                            .child(div().text_color(rgba(0xffffffad)).text_size(px(12.)).child(
                                if cfg!(target_os = "linux") {
                                    "Ctrl+N"
                                } else {
                                    "⌘N"
                                },
                            )),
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
                            .child(if cfg!(target_os = "linux") {
                                "Ctrl+K"
                            } else {
                                "⌘K"
                            })
                            .on_click(cx.listener(|this, _, w, cx| this.toggle_commands(w, cx))),
                    ),
            )
            .child(self.thread_scroll(index, size.height, cx))
            .into_any_element()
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
            .size_full()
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
