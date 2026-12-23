use super::{Chat, Intent, Submission, view::button};
use crate::press::{Press, Serial};
use globe_core::session::{Command, Decision, Status};
use gpui::{prelude::*, *};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Queue {
    messages: VecDeque<Submission>,
    /// How many messages have left the front, which tells the first ones apart.
    taken: usize,
    pub sending: bool,
    pub paused: bool,
}

impl Queue {
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    fn pop(&mut self) -> Option<Submission> {
        self.taken += 1;
        self.messages.pop_front()
    }
}

impl Chat {
    pub(super) fn can_queue(&self) -> bool {
        self.checkout.preparing.is_none()
            && !self.stopping
            && !self.queue.sending
            // The draft may be on its way to the agent as the reason for this decline.
            && !matches!(
                self.pending,
                Some(Command::Answer {
                    decision: Decision::Deny { .. },
                    ..
                })
            )
            && matches!(
                self.record.session.status(),
                Status::Working | Status::WaitingOnUser
            )
    }

    pub(super) fn enqueue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_queue() {
            return;
        }
        let draft = self.draft(window, cx);
        let text = draft.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        if self.queue.messages.is_empty() {
            self.queue.paused = false;
        }
        self.queue.messages.push_back(self.submission(text, cx));
        draft.update(cx, |input, cx| input.set_value("", window, cx));
        self.track_reply(cx);
        self.mentions = Default::default();
        cx.notify();
    }

    pub(super) fn advance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.queue.messages.front() else {
            return;
        };
        if self.queue.paused
            || self.queue.sending
            || self.busy()
            || self.archived()
            || self.picker.is_some()
            || self.error.is_some()
            || self.save_error
            || !next.matches(self, cx)
        {
            self.queue.paused = true;
            return;
        }
        self.queue.sending = true;
        self.in_workspace(Intent::Prompt(next.clone()), window, cx);
        if !self.busy() {
            self.pause_queue();
        }
    }

    pub(super) fn pause_queue(&mut self) {
        self.queue.paused = true;
        self.queue.sending = false;
    }

    pub(super) fn acknowledge_queued(&mut self, text: &str) -> bool {
        if self.queue.sending && self.queue.messages.front().is_some_and(|m| m.text == text) {
            self.queue.pop();
            self.queue.sending = false;
            return true;
        }
        false
    }

    pub(super) fn queue_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let next = self.queue.messages.front()?;
        let label = if self.queue.sending {
            "Sending"
        } else if self.queue.paused {
            "Paused"
        } else {
            "Queued"
        };
        let count = self.queue.messages.len();
        let first = Serial(self.queue.taken);
        let mut row = div()
            .debug_selector(|| "queue-bar".into())
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(12.))
            .text_color(rgb(0xd6cdeb))
            .child(format!("{label} · {count}"))
            .child(
                div().min_w_0().flex_1().truncate().child(
                    next.text
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(96)
                        .collect::<String>(),
                ),
            );
        if !self.queue.sending {
            if !self.busy() && next.matches(self, cx) {
                row = row.child(button("queue-resume", "Resume").acts_on(first).on_click(
                    cx.listener(|this, _, w, cx| {
                        this.queue.paused = false;
                        this.error = None;
                        this.advance(w, cx);
                        cx.notify();
                    }),
                ));
            }
            row = row
                .child(
                    button("queue-edit", "Edit")
                        .acts_on(first)
                        .on_click(cx.listener(|this, _, w, cx| {
                            if !this.queue.sending
                                && let Some(next) = this.queue.pop()
                            {
                                this.queue.paused = true;
                                this.append_draft(&next.text, w, cx);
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
                            if !this.queue.sending {
                                this.queue.pop();
                                cx.notify();
                            }
                        })),
                );
        }
        Some(row)
    }
}
