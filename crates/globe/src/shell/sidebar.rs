use super::{
    NewThread, OpenCommands, OpenSettings, Page, Shell, ToggleSidebar, fit_sidebar, pane::reusable,
    shortcuts,
};
use crate::{
    glyph::{self, Glyph},
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn title_bar(&self, width: Pixels, ink: Rgba, cx: &mut Context<Self>) -> Div {
        let collapsed = self.sidebar_collapsed && self.panel.is_none();
        let named = width >= px(264.) && (!collapsed || width >= px(304.));
        let brand = div()
            .debug_selector(|| "globe-brand".into())
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(ui::pt(14.))
            .line_height(ui::pt(22.))
            .text_color(if self.panel.is_some() {
                gpui::white()
            } else {
                ui::STRONG.into()
            })
            .font_weight(FontWeight::SEMIBOLD)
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
                        .flex()
                        .gap(px(4.))
                        .child("Globe")
                        .child(
                            div()
                                .font_weight(FontWeight::NORMAL)
                                .text_color(if self.panel.is_some() {
                                    gpui::white()
                                } else {
                                    ui::SIDE_MUTED.into()
                                })
                                .child("ADE"),
                        ),
                )
            });
        let bar = div()
            .absolute()
            .top_0()
            .left_0()
            .w(width)
            .h(super::SIDEBAR_TOP)
            .pr(px(10.))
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
        let label = if collapsed {
            "Show sidebar"
        } else {
            "Hide sidebar"
        };
        let tip = format!("{label}  {}", shortcuts::label(&ToggleSidebar, cx));
        bar.when(collapsed && self.peek.is_none(), |s| {
            s.children(self.needing_button(cx).map(|needing| {
                div()
                    .absolute()
                    .left(width)
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(needing)
            }))
            .child(self.settings_button(cx))
            .child(self.graph_button(cx))
        })
        .child(
            control("toggle-sidebar", label, glyph::SIDEBAR)
                .tip(tip)
                .acts_on(label)
                .on_click(cx.listener(|this, _, w, cx| this.toggle_sidebar(w, cx))),
        )
    }

    pub(super) fn settings_button(&self, cx: &Context<Self>) -> ui::Button {
        control("settings", "Settings", glyph::SETTINGS)
            .tip(format!("Settings  {}", shortcuts::label(&OpenSettings, cx)))
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)))
    }

    pub(super) fn graph_button(&self, cx: &Context<Self>) -> ui::Button {
        let space = &self.spaces[self.active];
        let graph = space.page == Page::Graph;
        let label = if graph {
            "Back to chat"
        } else {
            "Project graph"
        };
        control("graph-toggle", "Project graph", glyph::GRAPH)
            .tip(label)
            .selected(graph)
            .bg(if graph { ui::SIDE_SELECTED } else { ui::NONE })
            .acts_on((space.id(), label))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show(if graph { Page::Chat } else { Page::Graph }, window, cx)
            }))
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
            .pl(px(7.))
            .pr(px(8.))
            .pt(super::SIDEBAR_TOP)
            .pb(px(4.))
            .text_size(ui::pt(14.))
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
        let width = self.sidebar_size(window).width;
        let column = div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.project_toolbar(index, finder.is_some(), width, cx));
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
            .children(self.local_server_note(cx))
            .children(self.limit_note(cx));
        let Some(finder) = finder else {
            let column = column
                .when(self.has_messages(index), |column| {
                    column.child(self.messages_button(index, cx))
                })
                .when(self.has_board(index), |column| {
                    column.child(self.board_button(index, cx))
                });
            if index == self.active && matches!(self.spaces[index].page, super::Page::Board(_)) {
                return column
                    .child(self.talk_column(cx))
                    .child(notes)
                    .into_any_element();
            }
            if self.in_inbox() {
                return column
                    .child(self.attention_list(cx))
                    .child(notes)
                    .into_any_element();
            }
            return column
                .when(self.spaces.len() > 1 && !self.all_projects(), |column| {
                    column.child(self.project_filter(index, cx))
                })
                .child(self.thread_scroll(index, cx))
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

    fn project_toolbar(&self, index: usize, open: bool, width: Pixels, cx: &Context<Self>) -> Div {
        let inbox = self.in_inbox();
        let filtered = self.spaces.len() > 1 && !self.all_projects() && !inbox;
        // Linux Ctrl shortcuts and custom bindings can use more room than the icons.
        let hints = width >= px(264.);
        let commands = shortcuts::label(&OpenCommands, cx);
        let shortcut_label = shortcuts::label(&NewThread, cx);
        let short_keys = commands.chars().count() <= 2 && shortcut_label.chars().count() <= 2;
        let inbox_label = if width >= px(340.) || (width >= px(320.) && short_keys) {
            Some("All projects")
        } else if width >= px(320.) || (hints && short_keys) {
            Some("Inbox")
        } else {
            None
        };
        // At 264px with the inbox icon, both hints have up to 50px each.
        let mut bar = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(2.))
            .mx(px(2.))
            .h(px(42.))
            .mb(px(5.));
        if !open {
            bar = bar.child(
                button("command-bar", "Search and commands")
                    .tip(format!("Search and commands  {commands}"))
                    .quiet()
                    .min_w_0()
                    .flex_1()
                    .flex_shrink_1()
                    .justify_start()
                    .px(px(3.))
                    .gap(px(3.))
                    .h(px(30.))
                    .text_color(ui::SIDE_MUTED)
                    .text_size(ui::pt(14.))
                    .child(glyph::SEARCH.draw(px(17.), ui::SIDE_MUTED))
                    .when(!hints || width >= px(390.) || commands.is_empty(), |s| {
                        s.child(div().min_w_0().truncate().child("Search"))
                    })
                    .when(hints && !commands.is_empty(), |s| {
                        s.child(shortcut("commands-shortcut", commands))
                    })
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_commands(w, cx))),
            );
        } else {
            bar = bar.child(
                div()
                    .flex_1()
                    .pl(px(7.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Projects"),
            );
        }
        let project = &self.spaces[index];
        let label = if filtered {
            format!("Projects, filtered to {}", project.project.name())
        } else {
            "Projects, switch space or filter threads".to_owned()
        };
        let icon = if open { glyph::CLOSE } else { glyph::FILTER };
        bar = bar.child(
            control("space-menu", "Projects", icon)
                .name(label)
                .tip(if open {
                    "Close projects"
                } else {
                    "Filter by project"
                })
                .selected(filtered)
                .bg(if filtered {
                    ui::SIDE_SELECTED
                } else {
                    ui::NONE
                })
                .acts_on(if open { "close" } else { "open" })
                .on_click(cx.listener(|this, _, window, cx| this.open_finder(window, cx))),
        );
        if open {
            return bar;
        }
        let tip = if self.all_projects() {
            format!(
                "New thread  {shortcut_label}\nShift-click to start in {}",
                project.project.name()
            )
        } else {
            format!("New thread  {shortcut_label}")
        };
        let inbox_tip = if inbox {
            "Close all projects inbox"
        } else {
            "All projects inbox · Questions, running work and replies"
        };
        bar.child(
            button("all-projects", "All projects inbox")
                .small()
                .quiet()
                .selected(inbox)
                .when(inbox, |s| s.bg(ui::SIDE_SELECTED))
                .tip(inbox_tip)
                .h(px(27.))
                .px(px(4.))
                .gap(px(4.))
                .text_color(ui::SIDE_MUTED)
                .map(|s| {
                    if let Some(label) = inbox_label {
                        s.child(label)
                    } else {
                        s.child(glyph::SPACES.draw(px(17.), ui::SIDE_MUTED))
                    }
                })
                .acts_on(inbox_tip)
                .on_click(cx.listener(|this, _, w, cx| this.toggle_inbox(w, cx))),
        )
        .child(
            control("open-project", "Open project", glyph::FOLDER_PLUS)
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, w, cx| this.choose_folder(w, cx))),
        )
        .child(
            button("new-thread", "New thread")
                .quiet()
                .h(px(27.))
                .px(px(3.))
                .gap(px(3.))
                .child(glyph::COMPOSE.draw(px(17.), ui::SIDE_MUTED))
                .when(hints && !shortcut_label.is_empty(), |s| {
                    s.child(shortcut("new-thread-shortcut", shortcut_label))
                })
                .selected(self.on_new_thread(index, cx))
                .bg(ui::NONE)
                .tip(tip)
                .acts_on((
                    project.id(),
                    if self.all_projects() {
                        "choose"
                    } else {
                        "start"
                    },
                ))
                .on_click(cx.listener(|this, _, window, cx| {
                    if window.modifiers().shift {
                        this.new_in_project(window, cx);
                    } else {
                        this.new_thread(window, cx);
                    }
                })),
        )
    }

    fn project_filter(&self, index: usize, cx: &Context<Self>) -> ui::Button {
        let space = &self.spaces[index];
        let name = space.project.name();
        button(
            "clear-project-filter",
            format!("Showing {name}. Show all projects"),
        )
        .tip("Show all projects")
        .quiet()
        .mb(px(5.))
        .w_full()
        .px(px(8.))
        .gap(px(7.))
        .bg(ui::SIDE_HOVER)
        .child(space.project.monogram(17.))
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(glyph::CLOSE.draw(px(15.), ui::SIDE_MUTED))
        .acts_on(space.id())
        .on_click(cx.listener(|this, _, w, cx| this.clear_project_filter(w, cx)))
    }

    /// The part of the sidebar that scrolls.
    fn thread_scroll(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("thread-scroll")
            .debug_selector(|| "thread-scroll".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(self.thread_scroll_handle(index))
            .child(self.thread_list(index, cx))
    }
}

fn shortcut(selector: &'static str, keys: String) -> Div {
    div()
        .debug_selector(move || selector.into())
        .flex_shrink_0()
        .max_w(px(50.))
        .truncate()
        .text_size(ui::pt(12.))
        .text_color(ui::SIDE_MUTED)
        .child(keys)
}

pub(super) fn control(id: &'static str, label: &'static str, icon: Glyph) -> ui::Button {
    button(id, label)
        .quiet()
        .tip(label)
        .size(px(27.))
        .px_0()
        .child(icon.draw(px(17.), ui::SIDE_MUTED))
}
