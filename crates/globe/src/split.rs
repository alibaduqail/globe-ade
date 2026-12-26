//! Keep both panes laid out at usable widths even with a wide sidebar.
// The trackpad can pan the pair when the window is narrower than both minima.
use gpui::{prelude::*, *};

/// A chat or a tool can't be used in less.
pub(crate) const LEAST: Pixels = px(424.);
/// What two of them and the line between them need.
pub(crate) const BOTH: Pixels = px(849.);

pub(crate) fn pair(id: &'static str, left: impl IntoElement, right: impl IntoElement) -> Div {
    let pane = |name: &'static str| {
        div()
            .debug_selector(|| name.into())
            .flex_1()
            .min_w(LEAST)
            .h_full()
            .overflow_hidden()
    };
    div().size_full().min_h_0().min_w_0().child(
        div()
            .id(id)
            .flex()
            .size_full()
            .overflow_x_scroll()
            .child(pane("split-left").child(left))
            .child(div().w(px(1.)).flex_shrink_0().h_full().bg(rgb(0x4a4656)))
            .child(pane("split-right").child(right)),
    )
}
