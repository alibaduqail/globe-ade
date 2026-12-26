//! The list of every space, opened from the space name in the sidebar.
use super::Shell;
use crate::{
    computer::Computer,
    press::{Fixed, Press},
    search::{self, Key},
    ui::{self, button},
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
    scroll: ScrollHandle,
}

impl Shell {
    pub(super) fn open_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.is_some() {
            return self.close_finder(window, cx);
        }
        // It opens in the sidebar of the space.
        self.talk = None;
        let mut order: Vec<_> = (0..self.spaces.len()).collect();
        order.sort_by_cached_key(|&i| {
            let space = &self.spaces[i];
            let mark = space.tally(cx).first();
            let used = Reverse(space.project.used_ms);
            let computers = &self.others.computers;
            let computer = space.computer.as_ref();
            // This computer comes first, and `None` before any place.
            let computer = computer.map(|one| computers.iter().position(|known| known == one));
            (computer, i != self.active, mark.is_none(), mark, used)
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a space"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(finder) = &mut this.finder
            {
                finder.cursor = 0;
                finder.scroll.scroll_to_item(0);
                cx.notify();
            }
        })
        .detach();
        search.focus_handle(cx).focus(window, cx);
        let cursor = order.iter().position(|&i| i == self.active).unwrap_or(0);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(cursor);
        self.finder = Some(Finder {
            search,
            order: order.into_iter().map(|i| self.spaces[i].id()).collect(),
            cursor,
            scroll,
        });
        cx.notify();
    }

    pub(super) fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.take().is_some() {
            self.focus_page(window, cx);
            cx.notify();
        }
    }

    /// Indices of the spaces that match the search, in list order.
    fn found(&self, finder: &Finder, cx: &App) -> Vec<usize> {
        let query = Key::new(&finder.search.read(cx).value());
        finder
            .order
            .iter()
            .filter_map(|id| self.find(*id))
            .filter(|&i| {
                let project = &self.spaces[i].project;
                let place = self.spaces[i]
                    .computer_name(cx)
                    .map_or_else(|| ui::path(&project.root), |computer| computer.to_string());
                let texts = [&Key::new(&project.name()), &Key::new(&place)];
                search::matches(&query, &texts)
            })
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
            finder.scroll.scroll_to_item(finder.cursor);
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
        let chosen = found.get(cursor).map(|&i| self.spaces[i].id());
        let rows: Vec<_> = found
            .iter()
            .enumerate()
            .map(|(at, &i)| {
                let row = self.finder_row(i, at == cursor, cx);
                let computer = &self.spaces[i].computer;
                let same = at > 0 && self.spaces[found[at - 1]].computer == *computer;
                // One child for each space, which is what the list scrolls to.
                div()
                    .when(!self.others.computers.is_empty() && !same, |s| {
                        s.child(computer_heading(computer.as_ref(), at == 0, false, cx))
                    })
                    .child(row)
            })
            .collect();
        let searching = !finder.search.read(cx).value().trim().is_empty();
        let bare = self.others.computers.iter().filter(|computer| {
            let mut spaces = self.spaces.iter();
            !searching && !spaces.any(|space| space.computer.as_ref() == Some(computer))
        });
        let bare: Vec<_> = bare
            .map(|computer| computer_heading(Some(computer), false, true, cx))
            .collect();
        let elsewhere = self.spaces[self.active].is_elsewhere();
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
                    .overflow_y_scroll()
                    .track_scroll(&finder.scroll)
                    .when(rows.is_empty(), |s| {
                        s.child(
                            div()
                                .px(px(10.))
                                .text_size(px(13.))
                                .text_color(ui::SIDE_MUTED)
                                .child("No spaces match"),
                        )
                    })
                    .children(rows)
                    .children(bare),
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
                    .when(!elsewhere, |s| {
                        s.child(
                            entry("profile", "Edit this space…")
                                .acts_on(self.spaces[self.active].id())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_profile(window, cx);
                                })),
                        )
                    }),
            )
    }

    fn finder_row(&self, i: usize, chosen: bool, cx: &Context<Self>) -> Stateful<Div> {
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
            .child(
                div()
                    .w(px(22.))
                    .flex_shrink_0()
                    .text_center()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::SIDE_MUTED)
                    .child(space.project.symbol()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(active, |s| s.font_weight(FontWeight::SEMIBOLD))
                    .child(space.project.name()),
            )
            .children(tally.badge(space.is_reached(cx), cx))
            .acts_on(id)
            .on_click(cx.listener(|this, id, window, cx| this.pick_space(*id, window, cx)))
    }
}

/// The name of a computer above its spaces, and why they may be old. `bare` is
/// one that shows no spaces.
fn computer_heading(computer: Option<&Entity<Computer>>, first: bool, bare: bool, cx: &App) -> Div {
    let known = computer.map(|computer| computer.read(cx));
    let name = known.map_or("This computer".into(), |known| known.name.clone());
    let line = known.and_then(Computer::line);
    let retry = line.as_ref().is_some_and(|line| line.retry);
    let text = match line {
        Some(line) => Some(line.text),
        None => bare.then(|| "It has no spaces yet.".into()),
    };
    div()
        .debug_selector(|| "finder-computer".into())
        .px(px(10.))
        .pt(px(if first { 2. } else { 10. }))
        .pb(px(4.))
        .flex()
        .flex_col()
        .items_start()
        .gap(px(4.))
        .text_size(px(12.))
        .text_color(rgba(0xffffffc8))
        .child(
            div()
                .w_full()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .children(text.map(|text| div().w_full().child(text)))
        .children(computer.filter(|_| retry).map(|computer| {
            button("finder-retry", "Try again now")
                .h(px(24.))
                .text_size(px(12.))
                .acts_on(computer.entity_id())
                .on_click({
                    let computer = computer.clone();
                    move |_, _, cx| computer.update(cx, Computer::try_again)
                })
        }))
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
