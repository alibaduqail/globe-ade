//! What the agent left running when its reply ended.

use super::Chat;
use crate::ui::{self, button};
use globe_core::{readable::visible, session::Task};
use gpui::{prelude::*, *};

impl Chat {
    pub(super) fn background_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let tasks = self.thread.read(|thread| {
            // During a reply, Stop in the composer is for that.
            let shown = !thread.busy();
            shown.then(|| thread.record().session.background().to_vec())
        })?;
        let first = tasks.first()?;
        let of = |task: &Task| visible(&task.description).replace('\n', " ");
        let says = match tasks.len() {
            1 => format!("Still running in the background: {}", of(first)),
            n => format!("{n} tasks still run in the background"),
        };
        let shown: Vec<String> = tasks.iter().map(|t| t.id.as_str().to_owned()).collect();
        Some(
            div()
                .debug_selector(|| "background-bar".into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .text_size(ui::pt(12.))
                .text_color(ui::MUTED)
                .child(div().min_w_0().flex_1().truncate().child(says))
                .child(
                    button("stop-background", "Stop")
                        .small()
                        .acts_on(shown)
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                ),
        )
    }
}
