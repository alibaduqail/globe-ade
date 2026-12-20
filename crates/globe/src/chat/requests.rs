//! Key the whole panel by request so GPUI cannot carry a mouse press over
//! to a replacement request. Recheck the id if the model changed before redraw.
use super::{Chat, view::button};
use globe_core::{
    claude,
    session::{Ask, Command, Decision, RequestId},
};
use gpui::{prelude::*, *};

impl Chat {
    fn answer(&mut self, id: &RequestId, allow: bool, cx: &mut Context<Self>) {
        if self.stopping || self.pending.is_some() || self.request_id().as_ref() != Some(id) {
            return;
        }
        let Some(request) = self.record.session.request(id) else {
            return;
        };
        let decision = if !allow {
            Decision::Deny {
                message: "Declined by the user.".into(),
            }
        } else {
            match &request.ask {
                Ask::Permission { input, .. } => Decision::Allow {
                    input: input.clone(),
                },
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
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if !self.busy() || self.stopping || self.pending.is_some() {
            return None;
        }
        let request = self.record.session.requests().first()?;
        let mut content = div()
            .id("content")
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
            } => {
                content = content
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Allow Claude to use {tool}?")),
                    )
                    .when_some(description.clone(), |s, d| s.child(d))
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_size(px(12.))
                            .child(format!("{input:#}")),
                    );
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
                        let id = request.id.clone();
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
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.request_id().as_ref() != Some(&id) {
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
        let yes = request.id.clone();
        let no = yes.clone();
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
                .bg(rgb(0x302e39))
                .border_1()
                .border_color(rgb(0x645b79))
                .text_size(px(13.))
                .child(content)
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("deny", "Deny").on_click(
                            cx.listener(move |this, _, _, cx| this.answer(&no, false, cx)),
                        ))
                        .child(
                            button("allow", label)
                                .bg(rgb(0x615688))
                                .when(!ready, |s| s.opacity(0.45))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.answer(&yes, true, cx)),
                                ),
                        ),
                ),
        )
    }
}
