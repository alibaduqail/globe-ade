use super::{Chat, view::button};
use crate::{
    models::Catalog,
    press::{Press, Serial},
};
use globe_engine::thread::Thread;
use gpui::{prelude::*, *};

impl Chat {
    pub(super) fn enqueue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.send_draft(window, cx, Thread::enqueue);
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
            let catalog = cx.global::<Catalog>();
            let resumable = |thread: &Thread| !thread.busy() && thread.next_matches(catalog);
            if self.thread.read(resumable) {
                row = row.child(button("queue-resume", "Resume").acts_on(first).on_click(
                    cx.listener(|this, &Serial(first), w, cx| {
                        this.hold();
                        let catalog = cx.global::<Catalog>();
                        // The buttons act on the prompt they were drawn beside.
                        let _ = this.thread.desk(|thread| {
                            (thread.queue().taken() == first).then(|| thread.resume_queue(catalog))
                        });
                        this.hear(w, cx);
                        cx.notify();
                    }),
                ));
            }
            row = row
                .child(
                    button("queue-edit", "Edit")
                        .acts_on(first)
                        .on_click(cx.listener(|this, &Serial(first), w, cx| {
                            let taken = this.thread.desk(|thread| {
                                (thread.queue().taken() == first).then(|| thread.take_queued())
                            });
                            if let Some(Ok(text)) = taken {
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
                        .on_click(cx.listener(|this, &Serial(first), _, cx| {
                            let removed = this.thread.desk(|thread| {
                                (thread.queue().taken() == first).then(|| thread.remove_queued())
                            });
                            if removed == Some(Ok(())) {
                                cx.notify();
                            }
                        })),
                );
        }
        Some(row)
    }
}
