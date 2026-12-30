use super::Shell;
use crate::ui;
use globe_core::policy;
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn policy_page(&self, _: &Context<Self>) -> Div {
        let mut lines = policy::current().description().into_iter();
        div().w_full().min_w_0().flex().flex_col().gap(px(12.))
            .text_size(px(13.)).line_height(px(19.))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child(lines.next().unwrap_or_default()))
            .children(lines.map(|line|div().child(line)))
            .child(div().text_color(ui::MUTED).child("This window reads the machine policy at startup. Restart Globe and its local service after a change."))
            .child(div().text_color(ui::MUTED).child("Run globe policy show in Terminal to inspect the policy currently installed on this computer."))
    }
}
