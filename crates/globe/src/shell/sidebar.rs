use super::{
    NewThread, OpenCommands, OpenSettings, Page, Shell, ToggleSidebar, fit_sidebar, pane::reusable,
    shortcuts,
};
use crate::{
    glyph::{self, Glyph},
    press::{Fixed, Press},
    ui::{self, Tip, button},
};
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
            return bar;
        }
        let control = |id: &'static str, label: &'static str, tip: String, icon: Glyph| {
            button(id, label)
                .tip(tip)
                .quiet()
                .w(px(24.))
                .h(px(28.))
                .px_0()
                .child(icon.draw(px(18.), rgba(0xffffffe6)))
        };
        let label = if self.sidebar_collapsed {
            "Show sidebar"
        } else {
            "Hide sidebar"
        };
        let tip = format!("{label}  {}", shortcuts::label(&ToggleSidebar, cx));
        let space = &self.spaces[self.active];
        let graph = space.page == Page::Graph;
        let needing = match self.sidebar_collapsed {
            true => self.needing_button(cx),
            false => None,
        };
        bar.children(needing.map(|needing| {
            div()
                .absolute()
                .left(width)
                .top_0()
                .h_full()
                .flex()
                .items_center()
                .child(needing)
        }))
        .child(
            control(
                "settings",
                "Settings",
                format!("Settings  {}", shortcuts::label(&OpenSettings, cx)),
                glyph::SETTINGS,
            )
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
        )
        .child(
            control(
                "graph-toggle",
                "Project graph",
                if graph {
                    "Back to chat"
                } else {
                    "Project graph"
                }
                .into(),
                glyph::GRAPH,
            )
            .selected(graph)
            .bg(if graph { ui::SIDE_SELECTED } else { ui::NONE })
            .acts_on(space.id())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show(if graph { Page::Chat } else { Page::Graph }, window, cx)
            })),
        )
        .child(
            control("toggle-sidebar", label, tip, glyph::SIDEBAR)
                .acts_on(label)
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
        let finder = self.finder.as_ref().filter(|_| index == self.active);
        let header = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .mb(px(7.))
            .child(self.space_header(index, finder.is_some(), cx))
            .when(finder.is_none(), |header| {
                let open = self.inbox.open;
                let label = if open {
                    "Show this project's threads"
                } else {
                    "Show questions, running work and replies across projects"
                };
                header.child(
                    button("all-projects", "All projects")
                        .small()
                        .quiet()
                        .selected(open)
                        .when(open, |s| s.bg(ui::SIDE_SELECTED))
                        .tip(label)
                        .acts_on(label)
                        .on_click(cx.listener(|this, _, w, cx| this.toggle_inbox(w, cx))),
                )
            });
        let column = div().size_full().flex().flex_col().child(header);
        // Below the list, so that what is clicked most stays where it is.
        // In a short window they scroll, so that threads stay in sight.
        let notes = div()
            .id("notes")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .max_h(relative(0.45))
            .overflow_y_scroll()
            .children(self.unread_notes(index, cx))
            .children(self.host_note(cx))
            .children(self.limit_note(cx));
        let Some(finder) = finder else {
            let threads = if self.inbox.open {
                self.inbox_list(cx).into_any_element()
            } else {
                self.thread_scroll(index, cx).into_any_element()
            };
            return column
                .child(new_thread_row(
                    self.on_new_thread(index, cx),
                    self.sidebar_size(window).width,
                    cx,
                ))
                .child(threads)
                .child(notes)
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
            .child(notes)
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
            .flex_1()
            .min_w_0()
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(3.))
            .rounded(px(9.))
            .cursor_pointer()
            .hover(|s| s.bg(ui::SIDE_HOVER))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(name),
            )
            .child(glyph::OPEN.draw(px(16.), ui::SIDE_MUTED).when(open, |s| {
                s.with_transformation(Transformation::rotate(percentage(0.5)))
            }))
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, window, cx| this.open_finder(window, cx)))
    }

    /// The part of the sidebar that scrolls.
    fn thread_scroll(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let space = &self.spaces[index];
        div()
            .id("thread-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&space.list_scroll)
            .child(self.thread_list(index, cx))
    }
}

fn new_thread_row(selected: bool, width: Pixels, cx: &Context<Shell>) -> Div {
    let shortcut = shortcuts::label(&NewThread, cx);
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
                .aria_selected(selected)
                .map(|s| match selected {
                    true => s.bg(ui::SIDE_SELECTED),
                    false => s.bg(rgba(0xffffff14)).hover(|s| s.bg(rgba(0xffffff26))),
                })
                .cursor_pointer()
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, w, cx| this.new_thread(w, cx)))
                .child(glyph::PLUS.draw(px(16.), white()))
                .child("New thread")
                .map(|button| {
                    // Ctrl+N and Ctrl+K need more space than their Mac equivalents.
                    if width < px(264.) {
                        return button.tooltip(Tip::view(format!("New thread  {shortcut}")));
                    }
                    button.child(div().flex_1()).child(
                        div()
                            .debug_selector(|| "new-thread-shortcut".into())
                            .text_color(ui::SIDE_MUTED)
                            .text_size(px(12.))
                            .child(shortcut),
                    )
                }),
        )
        .child(
            div()
                .id("command-bar")
                .debug_selector(|| "command-bar".into())
                .role(Role::Button)
                .aria_label("Command bar")
                .tooltip(Tip::view("Search and commands"))
                .rounded(px(9.))
                .bg(rgba(0xffffff14))
                .hover(|s| s.bg(rgba(0xffffff26)))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .min_w(px(40.))
                .px(px(5.))
                .text_size(px(12.))
                .child(shortcuts::label(&OpenCommands, cx))
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, w, cx| this.toggle_commands(w, cx))),
        )
}
