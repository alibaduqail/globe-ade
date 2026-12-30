//! The messages that wait for the running reply, above the draft. Each can be
//! rewritten in its place.
use super::Chat;
use crate::{
    models::Catalog,
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_core::runtime::Permissions;
use globe_core::session::{Command, Picture, TurnState};
use globe_engine::thread::{Action, Message, Refusal, Thread};
use gpui::{prelude::*, *};
use gpui_component::input::{Escape, InputEvent, Textarea, TextareaState};

/// A queued message with its own field. The engine keeps it back meanwhile.
pub(super) struct Rewriting {
    number: usize,
    field: Entity<TextareaState>,
    /// What the field says, for when no context is at hand to read it.
    text: String,
    attachments: Option<String>,
}

impl Rewriting {
    fn blank(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_none()
    }
}

impl Chat {
    fn follow_up_available(&self, cx: &App) -> bool {
        matches!(self.page, super::Page::Chat)
            && !self.on_board()
            && self.picker.is_none()
            && self.rename.is_none()
            && self.rewriting.is_none()
            && !self.mentions.visible
            && !self.bringing()
            && !self.branching
            && self.asked.is_none()
            && self.thread.request_id().is_none()
            && self.run_models.is_empty()
            && !self.pictures.adding()
            && !self.pictures.sending()
            && self.draft_field().is_some_and(|field| {
                let field = field.read(cx);
                field.is_editable() && !field.is_composing()
            })
    }

    pub(crate) fn edit_last_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.draft_focused(window, cx)
            || !self.follow_up_available(cx)
            || self.outgoing.is_some()
            || !self
                .draft_field()
                .is_some_and(|field| field.read(cx).selected_range() == (0..0))
        {
            return false;
        }
        let queue = self.thread.queue();
        let Some((number, ..)) = queue.previews().last() else {
            return false;
        };
        if queue.message(number).is_none() {
            return false;
        }
        self.rewrite_queued(number, window, cx);
        true
    }

    pub(crate) fn empty_for_steer(&self, cx: &App) -> bool {
        self.draft_value(cx).trim().is_empty()
            && self.pictures.list.is_empty()
            && !self.pictures.adding()
    }

    pub(crate) fn send_alternate(
        &mut self,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.draft_focused(window, cx) {
            return false;
        }
        let turn = self.thread.read(|t| {
            t.busy().then(|| {
                let starting = t.can_queue()
                    && (t.preparing().is_some()
                        || matches!(t.pending(), Some(Command::Prompt(_)))
                        || t.record()
                            .session
                            .turns()
                            .last()
                            .is_some_and(|last| last.state == TurnState::Queued));
                (
                    t.record().turn_count(),
                    starting,
                    t.queue().live_turn().map(str::to_owned),
                )
            })
        });
        // The field emits its Enter event after key dispatch. Even a refused
        // steer must never fall through to an ordinary send or enqueue.
        self.keys.press_taken = turn.is_some() || held || self.drafted_during_turn;
        let Some((turn, starting, target)) = turn else {
            return self.keys.press_taken;
        };
        if held || !self.follow_up_available(cx) || self.empty_for_steer(cx) || self.hold() {
            return true;
        }
        // An outgoing prompt has no reply to interrupt yet. Words written
        // while answering a request also belong after its reply.
        if starting || self.reply_to.is_some() {
            self.enqueue(window, cx);
            return true;
        }
        if self.outgoing.is_some() || self.local_command(window, cx) {
            return true;
        }
        let sent = self.send_draft(window, cx, |message| Action::Steer {
            turn,
            target: target.clone(),
            message,
        });
        if let Err(why) = sent {
            self.steer_refused(why, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn steer_queued(
        &mut self,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = self.thread.read(|t| {
            let (number, ..) = t.queue().previews().next()?;
            Some((
                t.busy().then(|| t.record().turn_count()),
                number,
                t.queue().live_turn().map(str::to_owned),
            ))
        });
        let Some((turn, number, target)) = target else {
            return false;
        };
        self.keys.press_taken = true;
        if !held && self.outgoing.is_none() && self.follow_up_available(cx) {
            self.promote_queued(turn, number, target, window, cx);
        }
        true
    }

    fn promote_queued(
        &mut self,
        turn: Option<usize>,
        number: usize,
        target: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hold() {
            return;
        }
        self.expect_same_models(cx);
        let sent = self.thread.desk_if_heard(Action::SteerQueued {
            turn,
            target,
            number,
        });
        self.hear(window, cx);
        match sent {
            Some(Ok(_)) => self.show_end(cx),
            Some(Err(why)) => self.steer_refused(why, cx),
            None => self.steer_refused(Refusal::Outdated, cx),
        }
        cx.notify();
    }

    fn steer_refused(&mut self, why: Refusal, cx: &mut Context<Self>) {
        let note = match why {
            Refusal::SettingsChanged => {
                "The workspace or agent settings changed. Check your selection before steering."
            }
            Refusal::Failed(why) => return self.stash_note(why, cx),
            Refusal::Paused | Refusal::Sending | Refusal::Held => {
                "Check the queued messages before steering."
            }
            Refusal::Unsaved => "The thread could not be saved. Try again once saving works.",
            _ => "The reply or queue changed. Check the thread before steering again.",
        };
        self.stash_note(note, cx);
    }

    pub(super) fn enqueue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.local_command(window, cx) && !self.waits_for_pictures(Action::Enqueue, cx) {
            let _ = self.send_draft(window, cx, Action::Enqueue);
        }
    }

    /// Lets a paused queue go on.
    pub(crate) fn resume_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let catalog = cx.global::<Catalog>();
        self.thread.read(|thread| thread.can_resume(catalog))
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
        Self::subscribe_here(
            cx,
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
            attachments: (!pictures.is_empty()).then(|| crate::pictures::label(&pictures)),
        });
        cx.notify();
    }

    /// Saves the new words of the message that is being rewritten.
    pub(super) fn keep_rewriting(&mut self) {
        if let Some(Rewriting { number, text, .. }) = self.rewriting.take()
            && globe_engine::side_chat::question(&text).is_none()
        {
            let _ = self.thread.desk(Action::RewriteQueued { number, text });
        }
    }

    fn end_rewriting(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        if keep && let Some(rewriting) = &mut self.rewriting {
            rewriting.text = rewriting.field.read(cx).value().to_string();
        }
        if keep && self.rewriting.as_ref().is_some_and(Rewriting::blank) {
            return;
        }
        if keep
            && self
                .rewriting
                .as_ref()
                .is_some_and(|r| globe_engine::side_chat::question(&r.text).is_some())
        {
            let _ = self.thread.desk(Action::Report(
                "Start a side chat from the composer, outside the queue.".into(),
            ));
            cx.notify();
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
        self.set_visuals(None, cx);
        let Some(Rewriting { number, text, .. }) = self.rewriting.take() else {
            return;
        };
        let queue = self.thread.queue();
        if queue.message(number).is_none_or(|old| old.text != text) {
            self.append_draft(&text, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn can_move_queued(&self, cx: &App) -> bool {
        self.rewriting.is_none()
            && self.thread.read(|thread| {
                thread.queue().len() > 1
                    && thread.check_queue_change(cx.global::<Catalog>()).is_ok()
            })
    }

    pub(crate) fn move_queued(
        &mut self,
        number: usize,
        before: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if self
            .thread
            .desk(Action::MoveQueued { number, before })
            .is_err()
        {
            self.stash_note(
                "The queue changed. Check its order before moving this message again.",
                cx,
            );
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
        let catalog = cx.global::<Catalog>();
        let other = |thread: &Thread| !thread.queue().sending() && !thread.all_match(catalog);
        let other = self.thread.read(other);
        let steer = queue.previews().next().and_then(|(number, ..)| {
            if other
                || queue.paused()
                || queue.message(number).is_none()
                || !self.follow_up_available(cx)
            {
                return None;
            }
            self.thread.read(|thread| {
                (thread.can_queue() && thread.pending().is_none() && thread.preparing().is_none())
                    .then(|| {
                        (
                            (Serial(thread.record().turn_count()), Serial(number)),
                            thread.queue().live_turn().map(str::to_owned),
                        )
                    })
            })
        });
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
                Some(when) => format!("The workspace, model, effort, plan mode, permissions, history sharing or setup changed since you queued these messages, so they won’t continue {when}."),
                None => "The workspace, model, effort, plan mode, permissions, history sharing or setup changed since you queued these messages.".into(),
            })
        } else if later.is_some() && self.thread.read(asks) {
            Some("The agent stops at its first question until you answer.".into())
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
            .when_some(steer, |title, target| {
                title.child(
                    button("queue-steer", "Steer")
                        .small()
                        .name("Steer with the first queued message")
                        .tip(if target.1.is_some() {
                            "Send the first queued message to the active turn"
                        } else {
                            "Stop this reply and send the first queued message now"
                        })
                        .acts_on(target)
                        .on_click(cx.listener(|this, ((Serial(turn), Serial(number)), target): &((Serial, Serial), Option<String>), w, cx| {
                            if this.follow_up_available(cx) {
                                this.promote_queued(Some(*turn), *number, target.clone(), w, cx);
                            }
                        })),
                )
            })
            .when(other, |title| {
                title.child(
                    button("queue-adopt", "Use what is selected now")
                        .small()
                        .tip(match &taken {
                            Some(when) => format!("They continue {when}, with the selected workspace, model, effort, plan mode, permissions and history sharing"),
                            None => "Sends all of these with the selected workspace, model, effort, plan mode, permissions and history sharing".into(),
                        })
                        .acts_on(self.thread.read(Thread::workspace_choice))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.change_time(Action::UseSelection, w, cx);
                        })),
                )
            })
            // As long as the limit is used up, that would only meet it again. A second
            // click on what was here before would do just that.
            .when(self.can_resume_queue(cx) && !(later.is_some() && self.limited(cx)), |title| {
                title.children(go_on).child(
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
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.resume_queue(w, cx))),
                )
            })
            .when(later.is_some(), |title| {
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
        let movable = self.can_move_queued(cx);
        let mut previous = None;
        let mut entries = queue.previews().peekable();
        let rows = std::iter::from_fn(|| {
            let (number, preview, pictures) = entries.next()?;
            let prior = previous.replace(number);
            let next = entries.peek().map(|(n, ..)| *n);
            Some(match &self.rewriting {
                Some(rewriting) if rewriting.number == number => self.rewriting_row(rewriting, cx),
                _ => {
                    let sending = prior.is_none() && queue.sending();
                    let neighbors = if movable { (prior, next) } else { (None, None) };
                    queue_row(number, preview, pictures, sending, neighbors, cx)
                }
            })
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
                                "The agent may already have the first message. \
                                 Check before sending it again.",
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
        let shows = rewriting.attachments.clone();
        let empty = rewriting.blank();
        div()
            .key_context("QueueEdit")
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
    number: usize,
    preview: &str,
    pictures: &[Picture],
    sending: bool,
    neighbors: (Option<usize>, Option<usize>),
    cx: &mut Context<Chat>,
) -> Div {
    let mut preview: String = preview.chars().take(200).collect();
    let shows = (!pictures.is_empty()).then(|| crate::pictures::label(pictures));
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
        .children(
            [
                ("queue-up", "↑", "Move up", neighbors.0.map(|n| (number, n))),
                (
                    "queue-down",
                    "↓",
                    "Move down",
                    neighbors.1.map(|n| (n, number)),
                ),
            ]
            .into_iter()
            .filter_map(|(id, label, title, pair)| {
                let (moved, before) = pair?;
                Some(
                    button((id, number), label)
                        .small()
                        .quiet()
                        .name(format!("{title} “{preview}”"))
                        .tip(title)
                        .acts_on((Serial(moved), Serial(before)))
                        .on_click(cx.listener(|this, &(Serial(n), Serial(before)), _, cx| {
                            this.move_queued(n, Some(before), cx);
                        })),
                )
            }),
        )
        .when(!sending, |row| {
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
            .child(
                button(("queue-remove", number), "Remove")
                    .small()
                    .quiet()
                    .name(format!("Remove “{preview}”"))
                    .acts_on(Serial(number))
                    .on_click(
                        cx.listener(|this, &Serial(number), _, cx| this.remove_queued(number, cx)),
                    ),
            )
        })
}
