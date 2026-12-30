use super::{Terminal, glyph, rio::Search, ui};
use crate::{
    press::Fixed,
    shell::reading::{Find, FindNext, FindPrevious},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, Input, InputEvent, InputState};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Newest,
    Next,
    Previous,
}

#[derive(Default)]
pub(super) struct Matches {
    pub index: usize,
    pub total: usize,
}

struct Finder {
    terminal: Entity<Terminal>,
    field: Option<Entity<InputState>>,
    matches: Matches,
    index: Search,
}

pub(super) fn with_find(
    terminal: Entity<Terminal>,
    body: Div,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let finder =
        window.use_keyed_state(("terminal-find", terminal.entity_id()), cx, |_, _| Finder {
            terminal,
            field: None,
            matches: Matches::default(),
            index: Search::default(),
        });
    div()
        .size_full()
        .flex()
        .flex_col()
        .on_action(window.listener_for(&finder, |f, _: &Find, w, cx| f.open(w, cx)))
        .on_action(window.listener_for(&finder, |f, _: &FindNext, _, cx| {
            f.search(Direction::Next, cx)
        }))
        .on_action(window.listener_for(&finder, |f, _: &FindPrevious, _, cx| {
            f.search(Direction::Previous, cx)
        }))
        .child(finder)
        .child(body)
}

impl Finder {
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = &self.field {
            field.update(cx, |input, cx| {
                input.select_all(window, cx);
                input.focus(window, cx);
            });
            return;
        }
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Find in terminal"));
        cx.subscribe(&field, |this, field, event, cx| {
            if this.field.as_ref() != Some(&field) {
                return;
            }
            let direction = match event {
                InputEvent::Change => Direction::Newest,
                InputEvent::PressEnter { shift: true, .. } => Direction::Previous,
                InputEvent::PressEnter { .. } => Direction::Next,
                _ => return,
            };
            this.search(direction, cx);
        })
        .detach();
        field.update(cx, |input, cx| input.focus(window, cx));
        self.field = Some(field);
        cx.notify();
    }

    fn search(&mut self, step: Direction, cx: &mut Context<Self>) {
        let Some(field) = &self.field else { return };
        let query = field.read(cx).value();
        if query.is_empty() {
            self.clear(cx);
        } else {
            self.matches = self.terminal.update(cx, |term, cx| {
                term.find_output(&mut self.index, &query, step, cx)
            });
        }
        cx.notify();
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        if self.matches.total != 0 {
            self.terminal
                .update(cx, |term, cx| term.clear_selection(cx));
        }
        self.matches = Matches::default();
        self.index = Search::default();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
        self.field = None;
        self.terminal.read(cx).focus_handle().focus(window, cx);
        cx.notify();
    }
}

impl Render for Finder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(field) = &self.field else {
            return div();
        };
        let Matches { index, total } = self.matches;
        let count = if field.read(cx).value().is_empty() {
            String::new()
        } else if total == 0 {
            "No matches".into()
        } else {
            format!("{index} of {total}")
        };
        let step = |id, icon, label, direction| {
            ui::button(id, label)
                .icon(icon)
                .small()
                .quiet()
                .when(total == 0, |b| b.off("No matches"))
                .acts_on(Fixed)
                .on_click(cx.listener(move |this, _, _, cx| this.search(direction, cx)))
        };
        div()
            .child(
                div()
                    .id("terminal-find")
                    .role(Role::Search)
                    .capture_action(cx.listener(|this, _: &Escape, w, cx| {
                        cx.stop_propagation();
                        this.close(w, cx);
                    }))
                    .on_action(|_: &Enter, _, cx| cx.stop_propagation())
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .py(px(3.))
                    .bg(ui::RAISED)
                    .child(glyph::SEARCH.draw(ui::pt(15.), ui::MUTED))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "terminal-find-input".into())
                            .child(
                                Input::new(field)
                                    .appearance(false)
                                    .bordered(false)
                                    .aria_label("Find in terminal"),
                            ),
                    )
                    .child(
                        div()
                            .id("terminal-find-count")
                            .role(Role::Status)
                            .aria_label(count.clone())
                            .text_size(ui::pt(12.))
                            .text_color(ui::MUTED)
                            .child(count),
                    )
                    .child(step(
                        "terminal-find-previous",
                        glyph::UP,
                        "Previous match",
                        Direction::Previous,
                    ))
                    .child(step(
                        "terminal-find-next",
                        glyph::DOWN,
                        "Next match",
                        Direction::Next,
                    ))
                    .child(
                        ui::button("terminal-find-close", "Close search")
                            .icon(glyph::CLOSE)
                            .small()
                            .quiet()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, w, cx| this.close(w, cx))),
                    ),
            )
            .flex_shrink_0()
    }
}
