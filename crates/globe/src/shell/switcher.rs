//! Quick access to settings, project tools and recently used projects.
use super::{Panel, Project, Shell, inbox::Scope, shortcuts, sidebar::control};
use crate::{
    glyph,
    press::{Fixed, Press},
    ui::{self, Tip},
};
use gpui::{prelude::*, *};
use std::{
    cmp::Reverse,
    time::{SystemTime, UNIX_EPOCH},
};

const INSET: f32 = 7.;
const CELL: f32 = 24.;
const MORE: f32 = 26.;
const USAGE_WIDTH: Pixels = px(258.);

impl Project {
    pub(crate) fn mark(&self) -> String {
        let mut symbol = self.symbol();
        if self.profile.symbol.is_empty() && symbol.chars().count() == 1 {
            let name = self.name();
            let letters: String = name
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_uppercase)
                .take(2)
                .collect();
            if !letters.is_empty() {
                symbol = letters;
            }
        }
        symbol
    }

    pub(super) fn monogram(&self, edge: f32) -> Div {
        project_badge(self.mark(), rgb(self.theme.top.colors().1), edge)
    }
}

pub(crate) fn project_badge(symbol: String, tint: Rgba, edge: f32) -> Div {
    let size = if symbol.chars().count() == 1 {
        0.58
    } else {
        0.46
    };
    div()
        .size(px(edge))
        .flex_shrink_0()
        .rounded(px(edge * 0.24))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .text_color(tint)
        .bg(tint.opacity(0.13))
        .text_size(ui::pt(size * edge))
        .line_height(ui::pt(edge))
        .font_weight(FontWeight::BOLD)
        .child(symbol)
}

impl Shell {
    pub(super) fn touch_space(&mut self, index: usize) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_millis() as u64);
        let latest = self.spaces.iter().map(|s| s.project.used_ms).max();
        self.spaces[index].project.used_ms = now.max(latest.unwrap_or(0).saturating_add(1));
    }

    /// The spaces the switcher shows at this width.
    pub(super) fn shown_spaces(&self, width: Pixels, cx: &App) -> Vec<usize> {
        let mut order: Vec<_> = self.project_indices().collect();
        let tools = if width >= USAGE_WIDTH { 3. } else { 2. };
        let room = f32::from(width) - 2. * INSET - 27. * tools - 4.;
        if order.len() as f32 * CELL <= room {
            return order;
        }
        let capacity = (((room - MORE) / CELL) as usize).max(1);
        order.sort_by_cached_key(|&i| {
            let space = &self.spaces[i];
            let mark = space.tally(cx).first();
            (
                i != self.active,
                mark.is_none(),
                mark,
                Reverse(space.project.used_ms),
            )
        });
        order.truncate(capacity);
        order.sort_unstable();
        order
    }

    /// The next space in the switcher in one direction, if there is one.
    pub(super) fn neighbor(&self, direction: isize, window: &Window, cx: &App) -> Option<usize> {
        let shown = self.shown_spaces(self.sidebar_size(window).width, cx);
        let at = shown.iter().position(|&i| i == self.active)?;
        shown.get(at.checked_add_signed(direction)?).copied()
    }

    /// Like `neighbor`, but goes around at the ends.
    pub(super) fn cycle(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.shown_spaces(self.sidebar_size(window).width, cx);
        if let Some(at) = shown.iter().position(|&i| i == self.active) {
            let step = if forward { 1 } else { shown.len() - 1 };
            self.switch(shown[(at + step) % shown.len()], window, cx);
        } else if let Some(&i) = if forward { shown.first() } else { shown.last() } {
            self.switch(i, window, cx);
        }
    }

    pub(super) fn switcher(
        &mut self,
        _: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = self.sidebar_size(window).width;
        let shown = self.shown_spaces(width, cx);
        let hidden = self.project_indices().count() - shown.len();
        let buttons = shown
            .iter()
            .map(|&i| self.space_button(i, cx))
            .collect::<Vec<_>>();
        div()
            .size_full()
            .px(px(INSET))
            .flex()
            .items_center()
            .child(self.settings_button(cx))
            .child(self.graph_button(cx))
            .when(width >= USAGE_WIDTH, |bar| {
                bar.child(
                    control("sidebar-usage", "Usage", glyph::USAGE)
                        .acts_on(Fixed)
                        .on_click(
                            cx.listener(|this, _, w, cx| this.open_panel(Panel::Usage, w, cx)),
                        ),
                )
            })
            .child(div().flex_1())
            .children(buttons)
            .when(hidden > 0, |s| {
                s.child(
                    div()
                        .id("more-spaces")
                        .debug_selector(|| "more-spaces".into())
                        .role(Role::Button)
                        .aria_label(format!("All projects, {hidden} not shown"))
                        .tooltip(Tip::view("All projects"))
                        .w(px(MORE))
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(ui::SIDE_MUTED)
                        .hover(|s| s.bg(ui::SIDE_HOVER).text_color(white()))
                        .child(format!("+{hidden}"))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.open_finder(w, cx))),
                )
            })
            .into_any_element()
    }

    fn space_button(&self, i: usize, cx: &Context<Self>) -> Stateful<Div> {
        let space = &self.spaces[i];
        let selected = self.active == i;
        let tally = self.space_tally(i, cx);
        let mut tip = space.project.name();
        if tally.first().is_some() {
            tip.push_str(&format!(" · {}", tally.words()));
        }
        if space.glance.needs > 0 {
            tip.push_str(&format!(" · {} on the message board", space.glance.needs));
        }
        if selected {
            tip.push_str(" · Edit project");
        } else if let Some(slot) = self.project_indices().take(9).position(|index| index == i) {
            tip.push_str(&format!("  {}", shortcuts::space_label(slot, cx)));
        }
        let tip = SharedString::from(tip);
        let button = div()
            .id(("space", space.id()))
            .debug_selector(move || format!("space-{i}"))
            .role(Role::Button)
            .aria_selected(selected)
            .aria_label(tip.clone())
            .tooltip(Tip::view(tip))
            .w(px(CELL))
            .h(px(26.))
            .flex_shrink_0()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .map(|s| match selected {
                true => s.bg(ui::SIDE_SELECTED),
                false => s.hover(|s| s.bg(ui::SIDE_HOVER)),
            })
            .child(
                space
                    .project
                    .monogram(17.)
                    .when(!selected, |tile| tile.opacity(0.78)),
            )
            .when(space.glance.needs > 0, |button| {
                button.child(
                    super::board::badge("board-needs", space.glance.needs)
                        .absolute()
                        .top(px(-3.))
                        .left(px(-3.)),
                )
            })
            .children(tally.badge(cx).map(|badge| {
                div()
                    .debug_selector(move || format!("space-status-{i}"))
                    .absolute()
                    .top(px(-3.))
                    .right(px(-1.))
                    .child(badge)
            }));
        let id = space.id();
        if selected {
            button
                .acts_on(id)
                .on_click(cx.listener(|this, _, w, cx| this.open_profile(w, cx)))
        } else {
            button.acts_on(id).on_click(cx.listener(|this, id, w, cx| {
                if let Some(i) = this.find(*id) {
                    this.inbox.scope = Scope::Project;
                    this.switch(i, w, cx);
                }
            }))
        }
    }
}
