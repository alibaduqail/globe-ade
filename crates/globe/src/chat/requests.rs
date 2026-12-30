//! Every button acts on the request it was drawn for. Recheck the id if the
//! model changed before redraw.
use super::{
    Chat,
    questions::{Fields, attachments::Files},
    request_card::{self, Body, Read},
};
use crate::ui::{self, button};
use globe_core::{
    readable::visible,
    session::{Ask, Question, RequestId},
};
use globe_engine::thread::{Action, Reply, Thread};
use gpui::{prelude::*, *};

/// The user's answer to a request.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Deny,
    /// Allow this once. A question is answered this way.
    Once,
    /// Allow, and stop asking about what the request offers.
    Session,
}

impl Chat {
    /// `InputState::set_value` emits no change event, so every caller that
    /// clears the draft with it must also call this.
    pub(super) fn track_reply(&mut self, cx: &App) {
        if self.draft_value(cx).trim().is_empty() {
            self.reply_to = self.asked.clone();
        }
    }

    /// The request the screen last heard of, if the draft was written in answer
    /// to it. The agent may have withdrawn it since, and then answering it does
    /// nothing, so the draft survives.
    pub(super) fn replying_to(&self, cx: &App) -> Option<RequestId> {
        let asked = self.asked.as_ref()?;
        (self.reply_to.as_ref() == Some(asked)
            && !self.goal_draft(cx)
            && !self.form_pending()
            && self.thread.read(|thread| thread.pending().is_none())
            && self.thread.can_queue()
            && !self.draft_value(cx).trim().is_empty())
        .then(|| asked.id.clone())
    }

    pub(super) fn current_request(&self, id: &RequestId) -> bool {
        self.thread.read(|thread| {
            let Some(open) = thread.record().session.requests().first() else {
                return false;
            };
            open.id == *id
                && !thread.stopping()
                && thread.pending().is_none()
                && self
                    .card
                    .as_ref()
                    .is_some_and(|card| card.request.matches(open))
                && match self.form() {
                    Some(form) => form.current(thread),
                    None => Fields::turn(thread, open).is_none(),
                }
        })
    }

    /// What sending a reply to the open request does.
    pub(super) fn decline_name(&self) -> &'static str {
        let (sends, asks, plan) = self.thread.read(|thread| {
            let request = thread.record().session.requests().first();
            let asks = request.is_some_and(|r| matches!(r.ask, Ask::Question { .. }));
            let plan = request.is_some_and(|r| r.ask.plan().is_some());
            (thread.decline_carries_reply(), asks, plan)
        });
        if plan {
            return "Send and keep planning";
        }
        match (asks, sends) {
            (false, true) => "Deny and send",
            (false, false) => "Deny and queue",
            (true, true) => "Skip and send",
            (true, false) => "Skip and queue",
        }
    }

    pub(super) fn answer(
        &mut self,
        id: &RequestId,
        verdict: Verdict,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.current_request(id) {
            return;
        }
        let replying = self.replying_to(cx).as_ref() == Some(id);
        let denied = verdict == Verdict::Deny;
        let reason = (denied && replying).then(|| self.draft_value(cx).to_string());
        // Words that go to the agent now. Codex's join the queue instead.
        let says = reason.is_some() && self.thread.read(Thread::decline_carries_reply);
        let request = id.clone();
        let action = match verdict {
            Verdict::Deny => {
                if let Some(files) = self.form().and_then(|form| form.files.as_ref()) {
                    files.update(cx, Files::clear);
                }
                Action::Answer {
                    request,
                    reply: Reply::Deny { reason },
                }
            }
            Verdict::Once => {
                let choices = match self.form() {
                    Some(form) => {
                        let Ok(answers) = form.answers(&self.choices, cx) else {
                            return;
                        };
                        if let Some(files) = &form.files
                            && files.read(cx).ready().is_ok_and(|files| !files.is_empty())
                        {
                            self.answer_with_files(request, answers, window, cx);
                            return;
                        }
                        answers
                    }
                    None => match self.card.as_ref().map(|card| &card.body) {
                        Some(Body::Permission { .. }) => Vec::new(),
                        Some(Body::Question { questions, .. }) if self.chosen(questions) => {
                            self.choices.clone()
                        }
                        _ => return,
                    },
                };
                Action::Answer {
                    request,
                    reply: Reply::Allow { choices },
                }
            }
            Verdict::Session if self.form().is_some() => return,
            Verdict::Session => Action::AllowForSessionAtTheComputer { request },
        };
        self.expect_same_models(cx);
        let sent = self.thread.desk(action);
        if says && sent.is_ok() {
            self.show_end(cx);
        }
        self.hear(window, cx);
    }

    fn answer_with_files(
        &mut self,
        request: RequestId,
        choices: Vec<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.form() else { return };
        let (Some(files), Some(target)) = (form.files.clone(), form.target.clone()) else {
            return;
        };
        let Ok(ready) = files.read(cx).ready() else {
            return;
        };
        let Some(first) = ready.first() else { return };
        let question = first.info.question;
        let prepared = ready.to_vec();
        let ticket = files.update(cx, |files, cx| files.begin(question, cx));
        let job = cx
            .background_executor()
            .spawn(async move { target.stage(&prepared) });
        let files = files.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            let staged = job.await;
            let _ = this.update_in(cx, |chat, window, cx| {
                let Some(files) = files.upgrade() else { return };
                let error = staged.as_ref().err().cloned();
                if !files.update(cx, |files, cx| files.finish(ticket, error, cx)) {
                    return;
                }
                let Ok(staged) = staged else { return };
                if !chat.current_request(&request)
                    || chat.behind
                    || !chat.form().is_some_and(|form| {
                        form.files.as_ref() == Some(&files)
                            && form.answers(&chat.choices, cx).as_ref() == Ok(&choices)
                    })
                {
                    return;
                }
                chat.expect_same_models(cx);
                let reply = Reply::WithFiles {
                    choices,
                    batch: staged.batch(),
                };
                if chat.thread.desk(Action::Answer { request, reply }).is_err() {
                    files.update(cx, |draft, cx| {
                        let ticket = draft.begin(question, cx);
                        draft.finish(
                            ticket,
                            Some(
                                "Could not send these files. Review the answer and try again."
                                    .into(),
                            ),
                            cx,
                        );
                    });
                }
                chat.hear(window, cx);
            });
        })
        .detach();
    }

    /// An answer from a button or a key, which goes out only if it can be meant
    /// for the request on the card.
    pub(super) fn press_answer(
        &mut self,
        id: &RequestId,
        verdict: Verdict,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let allows = verdict != Verdict::Deny;
        if self.takes_answer(id, cx) && !(allows && !self.can_allow(id)) {
            self.answer(id, verdict, window, cx);
            // Tab may have brought the focus to a button that is gone now.
            self.compose(window, cx);
        }
    }

    /// Whether the card has been read to its end, and says all there is to say.
    pub(super) fn can_allow(&self, id: &RequestId) -> bool {
        let card = self.card.as_ref().filter(|card| card.request.id == *id);
        card.is_some_and(|card| card.complete() && card.read.get() == Read::ToTheEnd)
    }

    /// Whether every question has a choice.
    fn chosen(&self, questions: &[Question]) -> bool {
        !questions.is_empty()
            && self.choices.len() == questions.len()
            && self.choices.iter().all(|set| !set.is_empty())
    }

    pub(super) fn request_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.prepare_card(window, cx);
        let card = self.card.as_ref()?;
        let id = card.request.id.clone();
        let form_key = self.form_key();
        let file_key = self
            .form()
            .and_then(|f| f.files.as_ref())
            .map(|files| files.read(cx).revision());
        let error = card
            .form()
            .and_then(|form| form.answers(&self.choices, cx).err());
        let error = error.map(|message| SharedString::from(visible(&message).into_owned()));
        let provider = self.thread.read(Thread::active_provider).name();
        let others = self
            .thread
            .read(|thread| thread.record().session.requests().len())
            .saturating_sub(1);
        // More than the transcript above gets, but not in a small window.
        let height = window.viewport_size().height;
        let room = (height * 0.6).min(height - px(300.)).max(height * 0.4);
        let asks: SharedString = match &card.body {
            Body::Permission { asks, .. } => asks.clone(),
            Body::Question { .. } => "a question".into(),
        };
        let content = match &card.body {
            Body::Permission { rows, scroll, .. } => {
                // The lines above and below the text take the rest.
                let room = room - px(120.);
                request_card::permission(rows, scroll, &card.read, room, window, cx)
            }
            Body::Question {
                questions, scroll, ..
            } => self
                .questions(&id, questions, scroll, cx)
                .child(request_card::end(card.read.clone()))
                .into_any_element(),
        };
        let offers = matches!(card.body, Body::Permission { offers: true, .. });
        let plan = card.body.is_plan();
        let [yes, no] = card.body.answers();
        let needs_choice = matches!(&card.body, Body::Question { questions, form: None, .. } if !self.chosen(questions));
        let partly = card.read.get() == Read::Partly;
        // The text of the request needs the room more than the buttons do.
        let narrow = window.viewport_size().width < px(640.);
        // A key answers in the pane that has the keyboard, so only that one names it.
        let names_keys = !narrow && !self.behind;
        let label = |title: &str, keys: &str| match names_keys {
            true => format!("{title}  {keys}"),
            false => title.to_owned(),
        };
        let keys = crate::shell::allow_keys(cx);
        let main = if !partly {
            button("allow", label(yes, &keys))
                .main()
                .when(!card.complete(), |allow| {
                    allow.tip("Looking up the files it names")
                })
                .when(needs_choice, |allow| {
                    allow.off("Answer each question to continue")
                })
                .when_some(error.clone(), |allow, message| allow.off(message))
                .acts_on((id.clone(), (form_key, file_key)))
                .on_click(cx.listener(|this, (id, (key, revision)), w, cx| {
                    if this.form_key() == *key
                        && this
                            .form()
                            .and_then(|f| f.files.as_ref())
                            .map(|files| files.read(cx).revision())
                            == *revision
                    {
                        this.press_answer(id, Verdict::Once, w, cx);
                    }
                }))
        } else {
            button("read-on", label("Read on", &keys))
                .main()
                .tip("Shows more of the request. You can allow it once you have seen its end")
                .acts_on(id.clone())
                .on_click(cx.listener(|this, id, _, cx| this.read_on(id, cx)))
        };
        let deny = match self.replying_to(cx) {
            Some(_) => label(self.decline_name(), "↵"),
            None => label(no, &crate::shell::deny_keys(cx)),
        };
        let session =
            (offers && !(narrow && partly)).then(|| self.session_button(&id, partly, plan, cx));
        Some(
            div()
                .id(format!("request-{}-{}", id.as_str(), self.request_serial))
                .debug_selector(|| "request".into())
                .role(Role::AlertDialog)
                .aria_label(format!("{provider} asks: {asks}"))
                .flex()
                .flex_col()
                .flex_shrink_0()
                .max_h(room)
                .gap(px(8.))
                .p(px(13.))
                .rounded(px(12.))
                .bg(ui::RAISED)
                .border_1()
                .border_color(ui::ASKS)
                .text_size(ui::pt(13.))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .justify_between()
                        .gap(px(8.))
                        .text_size(ui::pt(12.))
                        .text_color(ui::MUTED)
                        .child(format!("{provider} asks"))
                        .when(others > 0, |line| {
                            line.child(
                                div()
                                    .debug_selector(|| "more-requests".into())
                                    .child(format!("{others} more after this")),
                            )
                        }),
                )
                .child(content)
                .when_some(error, |card, message| {
                    card.child(
                        div()
                            .id("acp-error")
                            .debug_selector(|| "acp-error".into())
                            .role(Role::Label)
                            .aria_value(message.clone())
                            .flex_shrink_0()
                            .max_h(ui::pt(42.))
                            .overflow_y_scroll()
                            .text_size(ui::pt(12.))
                            .text_color(ui::WARNING)
                            .child(message),
                    )
                })
                .when(partly, |card| {
                    card.child(
                        div()
                            .debug_selector(|| "more-below".into())
                            .flex_shrink_0()
                            .text_center()
                            .text_size(ui::pt(12.))
                            .text_color(ui::WARNING)
                            .child(match names_keys {
                                false => "↓ More below".to_owned(),
                                true => {
                                    format!("↓ More below · scroll or press {keys} to read it all")
                                }
                            }),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        // In a narrow pane they take two lines.
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.))
                        // Apart from the two that act once.
                        .children(session.map(|button| div().mr_auto().child(button)))
                        .child(
                            button("deny", deny)
                                .acts_on((id, form_key))
                                .on_click(cx.listener(|this, (id, key), w, cx| {
                                    if this.form_key() == *key {
                                        this.press_answer(id, Verdict::Deny, w, cx);
                                    }
                                })),
                        )
                        .child(main),
                ),
        )
    }
}
