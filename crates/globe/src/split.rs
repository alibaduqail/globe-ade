//! Keep both panes laid out at usable widths even with a wide sidebar.
// The trackpad can pan the pair when the window is narrower than both minima.
use gpui::{prelude::*, *};

pub(crate) fn pair(id: &'static str, left: impl IntoElement, right: impl IntoElement) -> Div {
    let pane = |name: &'static str| {
        div()
            .debug_selector(|| name.into())
            .flex_1()
            .min_w(px(424.))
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
