//! The messages that wait for the running reply, above the draft. Each can be
//! rewritten in its place.
use super::Chat;
use crate::{
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_core::runtime::Permissions;
use globe_engine::thread::{Action, Message, Thread, counted};
use gpui::{prelude::*, *};
use gpui_component::input::{Escape, InputEvent, Textarea, TextareaState};

/// A queued message with its own field. The engine keeps it back meanwhile.
pub(super) struct Rewriting {
    number: usize,
    field: Entity<TextareaState>,
    /// What the field says, for when no context is at hand to read it.
    text: String,
    /// How many it shows. They stay with it.
    pictures: usize,
}

impl Rewriting {
    fn blank(&self) -> bool {
        self.text.trim().is_empty() && self.pictures == 0
    }
}

impl Chat {
    pub(super) fn enqueue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.waits_for_pictures(Action::Enqueue) {
            let _ = self.send_draft(window, cx, Action::Enqueue);
        }
    }

    /// Lets a paused queue go on.
    pub(crate) fn resume_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.allows(&Action::ResumeQueue) {
            return;
        }
        self.hold();
        self.expect_same_models(cx);
        let idle = !self.thread.busy();
        if self.thread.desk(Action::ResumeQueue).is_ok() && idle {
            self.show_end(cx);
        }
        self.hear(window, cx);
        cx.notify();
    }

    pub(crate) fn can_resume_queue(&self, cx: &App) -> bool {
        let catalog = self.catalog(cx);
        self.allows(&Action::ResumeQueue) && self.thread.read(|thread| thread.can_resume(catalog))
    }

    /// The first message that is not on its way yet.
    pub(crate) fn first_queued(&self) -> Option<usize> {
        let queue = self.thread.queue();
        let mut waiting = queue.previews().skip(usize::from(queue.sending()));
        waiting.next().map(|(number, ..)| number)
    }

    pub(crate) fn rewrite_queued(
        &mut self,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.computer.is_some() {
            let _ = self.thread.desk(Action::HoldQueued(Some(number)));
            self.hear(window, cx);
            self.focus_draft(window, cx);
            return;
        }
        // Leaving one message for another keeps what was written in the first.
        self.keep_rewriting();
        let Some(message) = self.thread.queue().message(number).cloned() else {
            return;
        };
        let Message { text, pictures } = message;
        self.expect_same_models(cx);
        if self.thread.desk(Action::HoldQueued(Some(number))).is_err() {
            return;
        }
        let field = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 5)
                .submit_on_enter(true)
                .default_value(text.clone())
        });
        let end = text.len();
        field.update(cx, |field, cx| field.set_selected_range(end..end, cx));
        cx.subscribe_in(
            &field,
            window,
            |this, field, event: &InputEvent, w, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.end_rewriting(true, w, cx),
                InputEvent::Change => {
                    let text = field.read(cx).value().to_string();
                    if let Some(rewriting) = &mut this.rewriting {
                        rewriting.text = text;
                    }
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        field.focus_handle(cx).focus(window, cx);
        self.rewriting = Some(Rewriting {
            number,
            field,
            text,
            pictures: pictures.len(),
        });
        cx.notify();
    }

    /// Saves the new words of the message that is being rewritten.
    pub(super) fn keep_rewriting(&mut self) {
        if let Some(Rewriting { number, text, .. }) = self.rewriting.take() {
            let _ = self.thread.desk(Action::RewriteQueued { number, text });
        }
    }

    fn end_rewriting(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        if keep && self.rewriting.as_ref().is_some_and(Rewriting::blank) {
            return;
        }
        self.hold();
        self.expect_same_models(cx);
        if keep {
            self.keep_rewriting();
        }
        self.rewriting = None;
        // The message may be the next to go, and nothing else holds it back.
        let _ = self.thread.desk(Action::HoldQueued(None));
        self.hear(window, cx);
        self.focus_draft(window, cx);
        cx.notify();
    }

    /// The window closes, and its host may go on with the queue. Keeps the new
    /// words, and holds nothing back any more.
    pub(crate) fn leave_queue(&mut self) {
        if self.rewriting.is_some() {
            self.keep_rewriting();
            let _ = self.thread.desk(Action::HoldQueued(None));
        }
    }

    /// The message that is being rewritten went out without the new words, because its
    /// time came. They go to the composer.
    pub(super) fn left_while_rewriting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let queue = self.thread.queue();
        let gone = |rewriting: &mut Rewriting| queue.message(rewriting.number).is_none();
        if let Some(Rewriting { text, .. }) = self.rewriting.take_if(gone) {
            let last = self.thread.read(|thread| {
                let last = thread.record().session.turns().last();
                last.and_then(|turn| turn.prompt.clone())
            });
            if last.as_ref() != Some(&text) {
                self.append_draft(&text, window, cx);
            }
            cx.notify();
        }
    }

    /// The engine died with the queue in its hands, and the next one gives the
    /// messages new numbers. New words for one of them go to the composer.
    pub(crate) fn link_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Rewriting { number, text, .. }) = self.rewriting.take() else {
            return;
        };
        let queue = self.thread.queue();
        if queue.message(number).is_none_or(|old| old.text != text) {
            self.append_draft(&text, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn remove_queued(&mut self, number: usize, cx: &mut Context<Self>) {
        let mine = |rewriting: &mut Rewriting| rewriting.number == number;
        // The next one may go out now.
        self.hold();
        self.expect_same_models(cx);
        if self.thread.desk(Action::RemoveQueued(number)).is_ok() {
            self.rewriting.take_if(mine);
            cx.notify();
        }
    }

    pub(super) fn queue_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let queue = self.thread.queue();
        let waits = !queue.is_empty();
        let later = self.goes_on(cx);
        // Nothing runs that it could wait for, so it waits for the end of an edit.
        let edited = !queue.paused() && !self.thread.busy();
        let label = match &later {
            Some(later) => later,
            None if queue.sending() => "Sending",
            None if queue.paused() => "Paused",
            None if edited => "Waits for your edit",
            None => "Queued",
        };
        // Beside the reply that failed, the button has a place already.
        let go_on = match self.offers_again(cx) {
            Some(_) => None,
            None => self.later_button(false, cx),
        };
        let catalog = self.catalog(cx);
        let other = |thread: &Thread| !thread.queue().sending() && !thread.all_match(catalog);
        let other = self.computer.is_none() && self.thread.read(other);
        let asks = |thread: &Thread| {
            matches!(
                thread.record().permissions,
                Permissions::Manual | Permissions::Plan | Permissions::Edits
            )
        };
        let taken = self.thread.read(Thread::taken_time);
        let taken = taken
            .and_then(|at| crate::usage::when(at, cx))
            .filter(|_| other);
        let why = if other {
            Some(match &taken {
                Some(when) => format!("The model, effort, permissions or your own setup changed since these were written, so they won’t continue {when}."),
                None => "The model, effort, permissions or your own setup changed since these were written.".into(),
            })
        } else if later.is_some() && self.thread.read(asks) {
            Some("The agent stops at its first question until you answer.".into())
        } else if self.computer.is_some() && queue.paused() {
            self.thread.read(|thread| {
                let summary = thread.summary();
                (summary.state == globe_engine::thread::State::Failed)
                    .then(|| summary.note.map(|note| note.into_owned()))
                    .flatten()
            })
        } else {
            None
        };
        let title = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(ui::pt(25.))
            .pl(px(8.))
            .text_color(ui::MUTED)
            .child(
                div()
                    .flex_shrink_0()
                    .child(format!("{label} · {}", queue.len())),
            )
            .child(div().min_w_0().flex_1().children(why))
            .when(other, |title| {
                title.child(
                    button("queue-adopt", "Use what is selected now")
                        .small()
                        .tip(match &taken {
                            Some(when) => format!("They continue {when}, with the model, effort and permissions beside the message"),
                            None => "Sends all of these with the model, effort and permissions beside the message".into(),
                        })
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.change_time(Action::UseSelection, w, cx);
                        })),
                )
            })
            // As long as the limit is used up, that would only meet it again. A second
            // click on what was here before would do just that.
            .when_some(
                self.first_queued().filter(|_| {
                    self.can_resume_queue(cx) && !(later.is_some() && self.limited(cx))
                }),
                |title, first| title.children(go_on).child(
                    button(
                        "queue-resume",
                        if later.is_some() {
                            "Continue now"
                        } else {
                            "Resume"
                        },
                    )
                    .small()
                    .tip("Send these when the agent is free")
                    .acts_on(Serial(first))
                    .on_click(cx.listener(|this, &Serial(first), w, cx| {
                        if this.first_queued() == Some(first) {
                            this.resume_queue(w, cx);
                        }
                    })),
                ),
            )
            .when(later.is_some() && self.allows(&Action::Stay), |title| {
                title.child(
                    button("queue-stay", "Don’t")
                        .small()
                        .name("Don’t continue by itself")
                        .tip("Keep these here until you resume")
                        .acts_on(Fixed)
                        .on_click(
                            cx.listener(|this, _, w, cx| this.change_time(Action::Stay, w, cx)),
                        ),
                )
            });
        let rows = queue
            .previews()
            .enumerate()
            .map(|(i, (number, preview, pictures))| match &self.rewriting {
                Some(rewriting) if rewriting.number == number => self.rewriting_row(rewriting, cx),
                _ => {
                    let sending = i == 0 && queue.sending();
                    queue_row(self, number, preview, pictures.len(), sending, cx)
                }
            });
        waits.then(|| {
            div()
                .debug_selector(|| "queue-bar".into())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .pb(px(8.))
                .border_b_1()
                .border_color(ui::BORDER)
                .text_size(ui::pt(12.))
                .text_color(ui::TEXT)
                .child(title)
                .when(queue.may_have_gone(), |bar| {
                    bar.child(
                        div()
                            .debug_selector(|| "queue-may-have-gone".into())
                            .pl(px(8.))
                            .pb(px(4.))
                            .text_color(ui::WARNING)
                            .child(
                                "Globe stopped while sending the first one. \
                                 The agent may have it already.",
                            ),
                    )
                })
                .child(
                    div()
                        .id("queue-messages")
                        .role(Role::List)
                        .aria_label("Queued messages")
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .max_h(ui::pt(150.))
                        .overflow_y_scroll()
                        .children(rows),
                )
        })
    }

    fn rewriting_row(&self, rewriting: &Rewriting, cx: &mut Context<Self>) -> Div {
        let number = Serial(rewriting.number);
        let chat = cx.entity().downgrade();
        let shows = (rewriting.pictures > 0).then(|| counted(rewriting.pictures));
        let empty = rewriting.blank();
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(5.))
            // The composer would take the focus.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(|this, _: &Escape, w, cx| {
                cx.stop_propagation();
                this.end_rewriting(false, w, cx);
            }))
            .child(
                div()
                    .debug_selector(|| "queue-field".into())
                    .min_w_0()
                    .flex_1()
                    .rounded(px(6.))
                    .bg(ui::SUNKEN)
                    .child(
                        Textarea::new(&rewriting.field)
                            .appearance(false)
                            .bordered(false)
                            .aria_label("Queued message")
                            .on_paste(move |item, _, cx| {
                                chat.update(cx, |chat, cx| chat.refuse_paste(item, cx))
                                    .unwrap_or_default()
                            })
                            .w_full()
                            .text_size(ui::pt(13.)),
                    ),
            )
            .children(shows.map(|shows| div().flex_shrink_0().text_color(ui::MUTED).child(shows)))
            .child(
                button("queue-cancel", "Cancel")
                    .small()
                    .quiet()
                    .acts_on(number)
                    .on_click(cx.listener(|this, _, w, cx| this.end_rewriting(false, w, cx))),
            )
            .child(
                button("queue-save", "Save")
                    .small()
                    .when(empty, |save| {
                        save.off("Write something, or remove the message")
                    })
                    .acts_on(number)
                    .on_click(cx.listener(|this, _, w, cx| this.end_rewriting(true, w, cx))),
            )
    }
}

fn queue_row(
    chat: &Chat,
    number: usize,
    preview: &str,
    pictures: usize,
    sending: bool,
    cx: &mut Context<Chat>,
) -> Div {
    let mut preview: String = preview.chars().take(200).collect();
    let shows = (pictures > 0).then(|| counted(pictures));
    if preview.is_empty() {
        preview = shows.clone().unwrap_or_default();
    }
    let shows = shows.filter(|shows| *shows != preview);
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(5.))
        .h(ui::pt(25.))
        .pl(px(8.))
        .child(div().min_w_0().flex_1().truncate().child(preview.clone()))
        .children(shows.map(|shows| div().flex_shrink_0().text_color(ui::MUTED).child(shows)))
        .when(
            !sending && chat.allows(&Action::HoldQueued(Some(number))),
            |row| {
                row.child(
                    button(("queue-edit", number), "Edit")
                        .small()
                        .quiet()
                        .name(format!("Edit “{preview}”"))
                        .acts_on(Serial(number))
                        .on_click(cx.listener(|this, &Serial(number), w, cx| {
                            this.rewrite_queued(number, w, cx);
                        })),
                )
            },
        )
        .when(
            !sending && chat.allows(&Action::RemoveQueued(number)),
            |row| {
                row.child(
                    button(("queue-remove", number), "Remove")
                        .small()
                        .quiet()
                        .name(format!("Remove “{preview}”"))
                        .acts_on(Serial(number))
                        .on_click(cx.listener(|this, &Serial(number), _, cx| {
                            this.remove_queued(number, cx)
                        })),
                )
            },
        )
}
