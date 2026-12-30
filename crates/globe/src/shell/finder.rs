//! The list of every space, opened from the space name in the sidebar.
use super::Shell;
use crate::{
    press::{Fixed, Press},
    search::{self, Key},
    ui,
};
use gpui::{prelude::*, *};
use gpui_component::input::{
    Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};
use std::cmp::Reverse;

pub(super) struct Finder {
    search: Entity<InputState>,
    /// Fixed while the list is open, so that a row can't move under the
    /// pointer when an agent finishes. A space goes by the id of its graph.
    order: Vec<EntityId>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

impl Shell {
    pub(super) fn open_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.is_some() {
            return self.close_finder(window, cx);
        }
        let mut order: Vec<_> = (0..self.spaces.len()).collect();
        order.sort_by_cached_key(|&i| {
            let space = &self.spaces[i];
            let mark = space.tally(cx).first();
            let used = Reverse(space.project.used_ms);
            (i != self.active, mark.is_none(), mark, used)
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a space"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(finder) = &mut this.finder
            {
                finder.cursor = 0;
                finder.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach();
        search.focus_handle(cx).focus(window, cx);
        self.finder = Some(Finder {
            search,
            order: order.into_iter().map(|i| self.spaces[i].id()).collect(),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
        });
        cx.notify();
    }

    pub(super) fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.take().is_some() {
            self.focus_page(window, cx);
            cx.notify();
        }
    }

    /// Spaces that match the search, in list order.
    fn found(&self, finder: &Finder, cx: &App) -> Vec<EntityId> {
        let query = Key::new(&finder.search.read(cx).value());
        finder
            .order
            .iter()
            .filter_map(|id| self.find(*id))
            .filter(|&i| {
                let project = &self.spaces[i].project;
                let folder = project.root.to_string_lossy();
                let texts = [&Key::new(&project.name()), &Key::new(&folder)];
                search::matches(&query, &texts)
            })
            .map(|i| self.spaces[i].id())
            .collect()
    }

    fn step_finder(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(finder) = &self.finder else { return };
        let count = self.found(finder, cx).len();
        if let Some(finder) = &mut self.finder
            && count > 0
        {
            finder.cursor = (finder.cursor + if forward { 1 } else { count - 1 }) % count;
            finder
                .scroll
                .scroll_to_item(finder.cursor, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn pick_space(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        self.close_finder(window, cx);
        if let Some(i) = self.find(id) {
            self.switch(i, window, cx);
        }
    }

    pub(super) fn finder_view(&self, finder: &Finder, cx: &mut Context<Self>) -> Div {
        let found = self.found(finder, cx);
        let cursor = finder.cursor.min(found.len().saturating_sub(1));
        let chosen = found.get(cursor).copied();
        let count = found.len();
        let shell = cx.entity();
        let rows = uniform_list("space-options", count, move |range, _, cx| {
            shell.update(cx, |this, cx| {
                range
                    .map(|at| {
                        let id = found[at];
                        this.find(id)
                            .map(|i| this.finder_row(i, at == cursor, cx))
                            .unwrap_or_else(|| div().id(("removed-space", id)).h(px(34.)))
                    })
                    .collect()
            })
        })
        .track_scroll(&finder.scroll)
        .size_full();
        div()
            .debug_selector(|| "finder".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step_finder(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_finder(false, cx)))
            // Tab would take the focus out of the list and leave it open.
            .capture_action(cx.listener(|this, _: &IndentInline, _, cx| this.step_finder(true, cx)))
            .capture_action(
                cx.listener(|this, _: &OutdentInline, _, cx| this.step_finder(false, cx)),
            )
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close_finder(window, cx);
            }))
            .capture_action(cx.listener(move |this, _: &Enter, window, cx| {
                cx.stop_propagation();
                if let Some(id) = chosen {
                    this.pick_space(id, window, cx);
                }
            }))
            .child(Input::new(&finder.search).aria_label("Find a space"))
            .child(
                div()
                    .id("finder-results")
                    .role(Role::ListBox)
                    .aria_label("Spaces")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(count == 0, |s| {
                        s.child(
                            div()
                                .px(px(10.))
                                .text_size(px(13.))
                                .text_color(ui::SIDE_MUTED)
                                .child("No spaces match"),
                        )
                    })
                    .when(count > 0, |s| s.child(rows)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(rgba(0xffffff1c))
                    .child(
                        entry("new-project", "New project…")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_finder(window, cx);
                                this.welcome_step(super::welcome::Step::New, window, cx);
                            })),
                    )
                    .child(
                        entry("open-folder", "Open folder…")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_finder(window, cx);
                                this.choose_folder(window, cx);
                            })),
                    )
                    .child(
                        entry("profile", "Edit space…")
                            .acts_on(self.spaces[self.active].id())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_profile(window, cx)),
                            ),
                    ),
            )
    }

    fn finder_row(&self, i: usize, chosen: bool, cx: &Context<Self>) -> Stateful<Div> {
        crate::work::drew(crate::work::Part::SpaceRow);
        let space = &self.spaces[i];
        let id = space.id();
        let active = self.active == i;
        let tally = self.space_tally(i, cx);
        let mut label = space.project.name();
        if tally.first().is_some() {
            label.push_str(&format!(", {}", tally.words()));
        }
        div()
            .id(("finder-space", id))
            .debug_selector(move || format!("finder-{i}"))
            .role(Role::ListBoxOption)
            .aria_label(label)
            .aria_selected(chosen)
            .h(px(34.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(chosen, |s| s.bg(ui::SIDE_SELECTED))
            .when(!chosen, |s| s.hover(|s| s.bg(ui::SIDE_HOVER)))
            .child(space.project.emblem(20.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(active, |s| s.font_weight(FontWeight::SEMIBOLD))
                    .child(space.project.name()),
            )
            .children(tally.badge(cx))
            .acts_on(id)
            .on_click(cx.listener(|this, id, window, cx| this.pick_space(*id, window, cx)))
    }
}

fn entry(id: &'static str, title: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(title)
        .h(px(32.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(8.))
        .text_size(px(13.))
        .text_color(ui::SIDE_MUTED)
        .cursor_pointer()
        .hover(|s| s.bg(ui::SIDE_HOVER).text_color(white()))
        .child(title)
}
