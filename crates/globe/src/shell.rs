//! The window's frame: a tinted sidebar over the native blur, beside a rounded content card.

use gpui::{prelude::*, *};

const SIDEBAR_WIDTH: Pixels = px(264.);
const CARD_INSET: Pixels = px(8.);

pub struct Shell;

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .font_family(".SystemUIFont")
            .text_color(rgb(0xf2f2f4))
            .bg(linear_gradient(
                165.,
                linear_color_stop(rgba(0x73383ab9), 0.),
                linear_color_stop(rgba(0x372260b9), 1.),
            ))
            .child(
                div()
                    .debug_selector(|| "sidebar".into())
                    .w(SIDEBAR_WIDTH)
                    .h_full()
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .py(CARD_INSET)
                    .pr(CARD_INSET)
                    .child(
                        div()
                            .debug_selector(|| "card".into())
                            .size_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(6.))
                            .bg(rgb(0x1b1b1f))
                            .rounded(px(12.))
                            .shadow_lg()
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("globe"),
                            )
                            .child(div().text_size(px(13.)).text_color(rgba(0xffffff99)).child(
                                concat!(
                                    "Version ",
                                    env!("CARGO_PKG_VERSION"),
                                    ". No sessions yet."
                                ),
                            )),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    // A glob import would bring in `gpui::test` and make `#[gpui::test]` expand into itself.
    use super::{CARD_INSET, SIDEBAR_WIDTH, Shell};
    use gpui::{TestAppContext, px, size};

    #[gpui::test]
    fn the_card_takes_the_width_the_sidebar_leaves(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Shell);

        for width in [720., 1320.] {
            cx.simulate_resize(size(px(width), px(600.)));
            cx.run_until_parked();

            let sidebar = cx.debug_bounds("sidebar").unwrap();
            let card = cx.debug_bounds("card").unwrap();
            assert_eq!(sidebar.left(), px(0.));
            assert_eq!(sidebar.size.width, SIDEBAR_WIDTH);
            assert_eq!(card.left(), sidebar.right());
            assert_eq!(card.right(), px(width) - CARD_INSET);
            assert_eq!(card.size.height, px(600.) - CARD_INSET * 2.);
        }
    }
}
