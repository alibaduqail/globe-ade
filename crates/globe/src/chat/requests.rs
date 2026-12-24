//! Every button acts on the request it was drawn for. Recheck the id if the
//! model changed before redraw.
use super::{Chat, Provider, view::button};
use crate::press::Press;
use globe_core::{
    claude,
    session::{Ask, Command, Decision, RequestId},
};
use gpui::{prelude::*, *};

/// Claude Code gives this to the model as the tool's result, so it says whose
/// words these are.
pub(super) fn denial(reply: &str) -> String {
    match reply.trim() {
        "" => "Declined by the user.".into(),
        reply => format!("The user declined this request and said:\n{reply}"),
    }
}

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
            self.reply_to = self.request_id();
        }
    }

    /// The displayed request, if the draft was written in answer to it.
    pub(super) fn replying_to(&self, cx: &App) -> Option<RequestId> {
        self.request_id().filter(|id| {
            self.reply_to.as_ref() == Some(id)
                && self.pending.is_none()
                && self.can_queue()
                && !self.draft_value(cx).trim().is_empty()
        })
    }

    /// Codex's decline has no field for a reason.
    fn decline_carries_reply(&self) -> bool {
        match self.active_provider() {
            Provider::Claude => true,
            Provider::Codex => false,
        }
    }

    /// What sending a reply to the open request does.
    pub(super) fn decline_name(&self) -> &'static str {
        if self.decline_carries_reply() {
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
        if self.stopping || self.pending.is_some() || self.request_id().as_ref() != Some(id) {
            return;
        }
        let Some(request) = self.record.session.request(id) else {
            return;
        };
        let decision = if verdict == Verdict::Deny {
            let mut message = denial("");
            if self.replying_to(cx).is_some() {
                if self.decline_carries_reply() {
                    message = denial(&self.draft_value(cx));
                } else {
                    self.enqueue(window, cx);
                }
            }
            Decision::Deny { message }
        } else {
            match &request.ask {
                Ask::Permission { input, grants, .. } => {
                    let input = input.clone();
                    if verdict == Verdict::Once || grants.is_empty() {
                        Decision::Allow { input }
                    } else {
                        let grants = grants.clone();
                        Decision::AllowForSession { input, grants }
                    }
                }
                Ask::Question { questions, input } => {
                    if questions.is_empty()
                        || self.choices.len() != questions.len()
                        || self.choices.iter().any(Vec::is_empty)
                    {
                        return;
                    }
                    let labels = self
                        .choices
                        .iter()
                        .map(|set| set.join(", "))
                        .collect::<Vec<_>>();
                    let chosen = questions
                        .iter()
                        .zip(&labels)
                        .map(|(q, label)| (q.text.as_str(), label.as_str()))
                        .collect::<Vec<_>>();
                    claude::answer_questions(input, &chosen)
                }
            }
        };
        self.send(
            Command::Answer {
                request: id.clone(),
                decision,
            },
            cx,
        );
    }

    pub(super) fn request_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if !self.busy() || self.stopping || self.pending.is_some() {
            return None;
        }
        let request = self.record.session.requests().first()?;
        let mut offered = Vec::new();
        let mut content = div()
            .id("content")
            .debug_selector(|| "request-text".into())
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.));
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
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "Allow {} to use {tool}?",
                        self.active_provider().name()
                    )))
                    .when_some(description.clone(), |s, d| s.child(d))
                    .child(crate::readable::all(input));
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
                                .flex_shrink_0()
                                .cursor_pointer()
                                .rounded(px(6.))
                                .px(px(9.))
                                .py(px(6.))
                                .bg(rgba(if selected { 0xbbacff44 } else { 0xffffff10 }))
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
                                    s.child(div().text_color(rgb(0xc3c1cf)).child(d))
                                })
                                .acts_on(request.id.clone())
                                .on_click(cx.listener(move |this, id, _, cx| {
                                    if this.request_id().as_ref() != Some(id) {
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
        let offer =
            (!offered.is_empty()).then(|| self.session_offer(&request.id, &offered, window, cx));
        let session = (!offered.is_empty()).then(|| self.session_button(&request.id, cx));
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
                .min_h_0()
                // What is offered for the session needs room of its own.
                .max_h(window.viewport_size().height * if offered.is_empty() { 0.4 } else { 0.55 })
                .gap(px(10.))
                .p(px(13.))
                .rounded(px(12.))
                .bg(rgb(0x302e39))
                .border_1()
                .border_color(rgb(0x645b79))
                .text_size(px(13.))
                .child(crate::readable::with_more_below(
                    super::answer_keys::scroll_key(&request.id),
                    content,
                    window,
                    cx,
                ))
                .children(offer)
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
                                .bg(rgb(0x615688))
                                .when(!ready, |s| s.opacity(0.45))
                                .acts_on(request.id.clone())
                                .on_click(cx.listener(|this, id, w, cx| {
                                    this.answer(id, Verdict::Once, w, cx)
                                })),
                        ),
                ),
        )
    }
}
