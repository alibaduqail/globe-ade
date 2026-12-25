use super::{Chat, view::button};
use crate::press::{Press, Serial};
use globe_engine::thread::{Action, Done, Thread};
use gpui::{prelude::*, *};

impl Chat {
    pub(super) fn enqueue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.send_draft(window, cx, Action::Enqueue);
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
            .when(queue.may_have_gone(), |row| {
                row.child(
                    div()
                        .debug_selector(|| "queue-may-have-gone".into())
                        .text_color(rgb(0xffbba3))
                        .child("Globe stopped while sending this. The agent may have it already."),
                )
            })
            .child(div().min_w_0().flex_1().truncate().child(preview));
        if !sending {
            let catalog = self.catalog(cx);
            let resumable = |thread: &Thread| !thread.busy() && thread.next_matches(catalog);
            let resume = Action::ResumeQueue { first: first.0 };
            if self.thread.read(resumable) && self.thread.allows(&resume) {
                row = row.child(button("queue-resume", "Resume").acts_on(first).on_click(
                    cx.listener(|this, &Serial(first), w, cx| {
                        this.hold();
                        this.expect_same_models(cx);
                        // The buttons act on the prompt they were drawn beside.
                        let _ = this.thread.desk(Action::ResumeQueue { first });
                        this.hear(w, cx);
                        cx.notify();
                    }),
                ));
            }
        }
        if !sending && self.thread.allows(&Action::TakeQueued { first: first.0 }) {
            row = row
                .child(
                    button("queue-edit", "Edit")
                        .acts_on(first)
                        .on_click(cx.listener(|this, &Serial(first), w, cx| {
                            let taken = this.thread.desk(Action::TakeQueued { first });
                            match taken {
                                Ok(Done::Text(text)) => {
                                    this.append_draft(&text, w, cx);
                                    // Written as a follow-up, so it must not answer an open request.
                                    this.reply_to = None;
                                    this.focus(w, cx);
                                    cx.notify();
                                }
                                // Another computer gives it back later, or says why not.
                                taken if this.computer.is_some() => {
                                    this.follow_quiet(cx);
                                    if taken == Ok(Done::Yes) {
                                        this.focus(w, cx);
                                    }
                                }
                                _ => {}
                            }
                        })),
                )
                .child(
                    button("queue-remove", "Remove")
                        .acts_on(first)
                        .on_click(cx.listener(|this, &Serial(first), _, cx| {
                            let removed = this.thread.desk(Action::RemoveQueued { first });
                            this.follow_quiet(cx);
                            if removed == Ok(Done::Yes) {
                                cx.notify();
                            }
                        })),
                );
        }
        Some(row)
    }
}
