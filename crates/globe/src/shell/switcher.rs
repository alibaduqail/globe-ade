//! The row of spaces under the sidebar. It holds the ones in use, in their
//! saved order, so a long list of projects doesn't crowd out the current work.
use super::{
    Shell,
    board::{Place, Spot, badge},
    shortcuts,
};
use crate::{
    press::{Fixed, Press},
    ui::{self, Tip},
};
use gpui::{prelude::*, *};
use std::{
    cmp::Reverse,
    time::{SystemTime, UNIX_EPOCH},
};

const INSET: f32 = 10.;
const CELL: f32 = 31.;
/// The button that opens the list of every space.
const MORE: f32 = 36.;

impl Shell {
    pub(super) fn touch_space(&mut self, index: usize) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_millis() as u64);
        let latest = self.spaces.iter().map(|s| s.project.used_ms).max();
        self.spaces[index].project.used_ms = now.max(latest.unwrap_or(0) + 1);
    }

    /// The spaces the switcher shows at this width.
    pub(super) fn shown_spaces(&self, width: Pixels, cx: &App) -> Vec<usize> {
        let count = self.spaces.len();
        let tab = if self.host.apart() { CELL } else { 0. };
        let room = f32::from(width) - 2. * INSET - tab;
        if count as f32 * CELL <= room {
            return (0..count).collect();
        }
        let capacity = (((room - MORE) / CELL) as usize).max(1);
        let mut order: Vec<_> = (0..count).collect();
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
            self.turn_to(shown[(at + step) % shown.len()], window, cx);
        }
    }

    pub(super) fn switcher(
        &mut self,
        _: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = self.shown_spaces(self.sidebar_size(window).width, cx);
        let hidden = self.spaces.len() - shown.len();
        let buttons = shown
            .iter()
            .map(|&i| self.space_button(i, cx))
            .collect::<Vec<_>>();
        div()
            .size_full()
            .px(px(INSET))
            .flex()
            .items_center()
            .when(hidden == 0, |s| s.justify_center())
            .when(self.host.apart(), |s| s.child(self.talk_button(cx)))
            .children(buttons)
            .when(hidden > 0, |s| {
                s.child(div().flex_1()).child(
                    div()
                        .id("more-spaces")
                        .debug_selector(|| "more-spaces".into())
                        .role(Role::Button)
                        .aria_label(format!("All spaces, {hidden} not shown"))
                        .tooltip(Tip::view("All spaces"))
                        .w(px(MORE))
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(9.))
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

    /// The tab of Main Chat, with how much waits for the user in all spaces.
    fn talk_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        let selected = self.talk.is_some();
        let needs: usize = self.spaces.iter().map(|space| space.needs(cx)).sum();
        let mut tip = format!("Main Chat  {}", shortcuts::label(&super::OpenMainChat, cx));
        if needs > 0 {
            tip = format!("{tip} · {needs} for you");
        }
        let tip = SharedString::from(tip);
        div()
            .id("talk")
            .debug_selector(|| "talk".into())
            .role(Role::Button)
            .aria_selected(selected)
            .aria_label(tip.clone())
            .tooltip(Tip::view(tip))
            .w(px(CELL))
            .h(px(32.))
            .flex_shrink_0()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(9.))
            .cursor_pointer()
            .map(|s| match selected {
                true => s.bg(ui::SIDE_SELECTED),
                false => s.hover(|s| s.bg(ui::SIDE_HOVER)),
            })
            .child(
                svg()
                    .data(include_bytes!("../../../../assets/chat.svg"))
                    .size(px(19.))
                    .text_color(rgba(if selected { 0xffffffff } else { 0xffffffc9 })),
            )
            .when(needs > 0, |s| {
                s.child(
                    badge("talk-badge", needs)
                        .absolute()
                        .top(px(-4.))
                        .right(px(-3.)),
                )
            })
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, w, cx| {
                this.show_talk(Spot::At(Place::Main), w, cx);
            }))
    }

    fn space_button(&self, i: usize, cx: &Context<Self>) -> Stateful<Div> {
        let space = &self.spaces[i];
        let selected = self.active == i && self.talk.is_none();
        let symbol = space.project.symbol();
        let tally = self.space_tally(i, cx);
        let mut tip = space.project.name();
        if let Some(computer) = space.computer_name(cx) {
            tip.push_str(&format!(" on {computer}"));
        }
        if tally.first().is_some() {
            tip.push_str(&format!(" · {}", tally.words()));
        }
        if selected && space.is_elsewhere() {
            tip.push_str(" · All spaces");
        } else if selected {
            tip.push_str(" · Edit space");
        } else if i < 9 {
            tip.push_str(&format!("  {}", shortcuts::space_label(i, cx)));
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
            .h(px(32.))
            .flex_shrink_0()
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
            .text_color(ui::SIDE_MUTED)
            .map(|s| match selected {
                true => s.bg(ui::SIDE_SELECTED).text_color(white()),
                false => s.hover(|s| s.bg(ui::SIDE_HOVER).text_color(white())),
            })
            .child(symbol)
            .children(tally.badge(space.is_reached(cx), cx).map(|badge| {
                div()
                    .debug_selector(move || format!("space-status-{i}"))
                    .absolute()
                    .top(px(-3.))
                    .right(px(-1.))
                    .child(badge)
            }));
        let id = space.id();
        if selected && space.is_elsewhere() {
            // Its profile is on the other computer.
            button
                .acts_on(id)
                .on_click(cx.listener(|this, _, w, cx| this.open_finder(w, cx)))
        } else if selected {
            button
                .acts_on(id)
                .on_click(cx.listener(|this, _, w, cx| this.open_profile(w, cx)))
        } else {
            button.acts_on(id).on_click(cx.listener(|this, id, w, cx| {
                if let Some(i) = this.find(*id) {
                    this.switch(i, w, cx);
                }
            }))
        }
    }
}
