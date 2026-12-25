//! Every button acts on the request it was drawn for. Recheck the id if the
//! model changed before redraw.
use super::Chat;
use crate::{
    press::Press,
    ui::{self, button},
};
use globe_core::session::{Ask, RequestId};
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
        self.asked.clone().filter(|id| {
            self.reply_to.as_ref() == Some(id)
                && self.thread.read(|thread| thread.pending().is_none())
                && self.thread.can_queue()
                && !self.draft_value(cx).trim().is_empty()
        })
    }

    /// What sending a reply to the open request does.
    pub(super) fn decline_name(&self) -> &'static str {
        if self.thread.read(Thread::decline_carries_reply) {
            "Deny and send"
        } else {
            "Deny and queue"
        }
    }

    pub(super) fn answer(
        &mut self,
        id: &RequestId,
        verdict: Verdict,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let replying = self.replying_to(cx).as_ref() == Some(id);
        let denied = verdict == Verdict::Deny;
        let reason = (denied && replying).then(|| self.draft_value(cx).to_string());
        // Words that go to the agent now. Codex's join the queue instead.
        let says = reason.is_some() && self.thread.read(Thread::decline_carries_reply);
        let request = id.clone();
        let action = match verdict {
            Verdict::Deny => Action::Answer {
                request,
                reply: Reply::Deny { reason },
            },
            Verdict::Once => Action::Answer {
                request,
                reply: Reply::Allow {
                    choices: self.choices.clone(),
                },
            },
            Verdict::Session => Action::AllowForSessionAtTheComputer { request },
        };
        self.expect_same_models(cx);
        let sent = self.thread.desk(action);
        if says && sent.is_ok() {
            self.show_end(cx);
        }
        self.hear(window, cx);
    }

    pub(super) fn request_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let request = self.thread.read(|thread| {
            let open = !thread.stopping() && thread.pending().is_none();
            let first = thread.record().session.requests().first();
            first.filter(|_| open).cloned()
        })?;
        let mut offered = Vec::new();
        let mut content = div()
            .id("content")
            .debug_selector(|| "request-text".into())
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.));
        let provider = self.thread.read(Thread::active_provider).name();
        let (label, ready) = match &request.ask {
            Ask::Permission {
                tool,
                input,
                description,
                grants,
            } => {
                offered = grants.clone();
                let folder = self.working_directory();
                let input = globe_core::readable::blocks(input, &[&folder]);
                let tool = globe_core::readable::visible(tool);
                // A description that the input also holds is drawn once.
                let description = description
                    .as_deref()
                    .map(|d| globe_core::readable::visible(d).into_owned());
                let description = description.filter(|d| input.iter().all(|b| b.text != *d));
                content = content
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Allow {provider} to use {tool}?",)),
                    )
                    .when_some(description.clone(), |s, d| s.child(d))
                    .child(crate::readable::all(input, cx));
                ("Allow once", true)
            }
            Ask::Question { questions, .. } => {
                for (i, q) in questions.iter().enumerate() {
                    content = content.child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(q.text.clone()),
                    );
                    for (j, option) in q.options.iter().enumerate() {
                        let label = option.label.clone();
                        let selected = self.choices.get(i).is_some_and(|set| set.contains(&label));
                        let multi = q.multi_select;
                        content = content.child(
                            div()
                                .id(SharedString::from(format!("choice-{i}-{j}")))
                                .debug_selector(move || format!("choice-{i}-{j}"))
                                .role(if multi {
                                    Role::CheckBox
                                } else {
                                    Role::RadioButton
                                })
                                .aria_label(label.clone())
                                .aria_toggled(selected.into())
                                .flex_shrink_0()
                                .cursor_pointer()
                                .rounded(px(6.))
                                .px(px(9.))
                                .py(px(6.))
                                .bg(if selected { ui::SELECTED } else { ui::HOVER })
                                .hover(|s| s.bg(rgba(0xffffff22)))
                                .child(format!(
                                    "{} {}",
                                    if selected {
                                        "✓"
                                    } else if multi {
                                        "□"
                                    } else {
                                        "○"
                                    },
                                    label
                                ))
                                .when_some(option.description.clone(), |s, d| {
                                    s.child(div().text_color(ui::MUTED).child(d))
                                })
                                .acts_on(request.id.clone())
                                .on_click(cx.listener(move |this, id, _, cx| {
                                    if this.thread.request_id().as_ref() != Some(id) {
                                        return;
                                    }
                                    if this.choices.len() <= i {
                                        this.choices.resize_with(i + 1, Vec::new)
                                    }
                                    let set = &mut this.choices[i];
                                    if !multi {
                                        set.clear();
                                    }
                                    if set.contains(&label) {
                                        set.retain(|v| v != &label)
                                    } else {
                                        set.push(label.clone())
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                }
                (
                    "Answer",
                    !questions.is_empty()
                        && self.choices.len() == questions.len()
                        && self.choices.iter().all(|s| !s.is_empty()),
                )
            }
        };
        let label = format!("{label}  {}", crate::shell::allow_keys(cx));
        // Under the request itself, so that a small window shows that first.
        if !offered.is_empty() {
            content = content.child(self.session_offer(&offered, cx));
        }
        let session = (!offered.is_empty()).then(|| self.session_button(&request.id, window, cx));
        let deny = match self.replying_to(cx) {
            Some(_) => format!("{}  ↵", self.decline_name()),
            None => "Deny".into(),
        };
        Some(
            div()
                .id(format!("request-{}", request.id.as_str()))
                .debug_selector(|| "request".into())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .max_h(window.viewport_size().height * 0.4)
                .gap(px(10.))
                .p(px(13.))
                .rounded(px(12.))
                .bg(ui::RAISED)
                .border_1()
                .border_color(ui::ASKS)
                .text_size(px(13.))
                .child(crate::readable::with_more_below(
                    super::answer_keys::scroll_key(&request.id),
                    content,
                    window,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .justify_end()
                        .gap(px(8.))
                        // Apart from the two that act once.
                        .children(session.map(|button| div().mr_auto().child(button)))
                        .child(button("deny", deny).acts_on(request.id.clone()).on_click(
                            cx.listener(|this, id, w, cx| this.answer(id, Verdict::Deny, w, cx)),
                        ))
                        .child(
                            button("allow", label)
                                .main()
                                .when(!ready, |allow| {
                                    allow.off("Choose an answer to each question")
                                })
                                .acts_on(request.id.clone())
                                .on_click(cx.listener(|this, id, w, cx| {
                                    this.answer(id, Verdict::Once, w, cx)
                                })),
                        ),
                ),
        )
    }
}
