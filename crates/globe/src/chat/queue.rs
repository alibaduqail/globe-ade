use super::{Chat, view::button};
use crate::{
    models::Catalog,
    press::{Press, Serial},
};
use gpui::{prelude::*, *};

impl Chat {
    pub(super) fn enqueue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft(window, cx).read(cx).value();
        let _ = self.thread.enqueue(cx.global::<Catalog>(), &text);
        self.follow(window, cx);
    }

    pub(super) fn queue_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let queue = self.thread.queue();
        let preview = queue.preview()?.chars().take(96).collect::<String>();
        let sending = queue.sending();
        let label = if sending {
            "Sending"
        } else if queue.paused() {
            "Paused"
        } else {
            "Queued"
        };
        let count = queue.len();
        let first = Serial(queue.taken());
        let mut row = div()
            .debug_selector(|| "queue-bar".into())
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(12.))
            .text_color(rgb(0xd6cdeb))
            .child(format!("{label} · {count}"))
            .child(div().min_w_0().flex_1().truncate().child(preview));
        if !sending {
            if !self.thread.busy() && self.thread.next_matches(cx.global::<Catalog>()) {
                row = row.child(button("queue-resume", "Resume").acts_on(first).on_click(
                    cx.listener(|this, _, w, cx| {
                        this.hold();
                        let _ = this.thread.resume_queue(cx.global::<Catalog>());
                        this.follow(w, cx);
                        cx.notify();
                    }),
                ));
            }
            row = row
                .child(
                    button("queue-edit", "Edit")
                        .acts_on(first)
                        .on_click(cx.listener(|this, _, w, cx| {
                            if let Ok(text) = this.thread.take_queued() {
                                this.append_draft(&text, w, cx);
                                // Written as a follow-up, so it must not answer an open request.
                                this.reply_to = None;
                                this.focus(w, cx);
                                cx.notify();
                            }
                        })),
                )
                .child(
                    button("queue-remove", "Remove")
                        .acts_on(first)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.thread.remove_queued().is_ok() {
                                cx.notify();
                            }
                        })),
                );
        }
        Some(row)
    }
}
