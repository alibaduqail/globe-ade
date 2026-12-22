use super::{Changed, Chat, Model, ModelPicker, Page, Provider, view::button};
use crate::model_picker::Picked;
use globe_core::session::ItemContent;
use gpui::{prelude::*, *};

impl Chat {
    pub(crate) fn model(&self) -> &Model {
        self.record.model.as_ref().unwrap_or(&self.default_model)
    }

    pub(super) fn active_model(&self) -> &Model {
        self.agent
            .as_ref()
            .map_or_else(|| self.model(), |a| &a.model)
    }

    pub fn set_space_default(&mut self, default: Model, cx: &mut Context<Self>) {
        if self.default_model != default {
            if self.record.model.is_none() {
                self.effort = None;
                self.effort_choices = None;
            }
            self.default_model = default;
            self.picker = None;
            cx.notify();
        }
    }

    pub(super) fn missing_provider(&mut self, cx: &mut Context<Self>) {
        self.error = Some(format!(
            "{} is missing. Open Settings → AI subscriptions to install it.",
            self.model().provider.name()
        ));
        cx.emit(Changed);
        cx.notify();
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archived()
            || self.checkout.preparing.is_some()
            || !matches!(self.checkout.page, Page::Chat)
        {
            return;
        }
        let picker = cx.new(|cx| {
            ModelPicker::new(
                self.model().clone(),
                Some(self.default_model.clone()),
                window,
                cx,
            )
        });
        cx.subscribe_in(&picker, window, |this, source, pick: &Picked, w, cx| {
            if this.picker.as_ref() != Some(source) {
                return;
            }
            this.picker = None;
            this.focus(w, cx);
            if !matches!(pick, Picked::Cancel) {
                let old = this.model().clone();
                this.record.model = match pick {
                    Picked::Model(m) => Some(m.clone()),
                    _ => None,
                };
                if this.model() != &old {
                    this.queue.paused = true;
                    this.effort = None;
                    this.effort_choices = None;
                }
                this.error = None;
                this.save(cx);
                cx.emit(Changed);
            }
            cx.notify();
        })
        .detach();
        self.picker = Some(picker);
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn selector(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let next = self.busy() && self.active_model() != self.model();
        let title = if next {
            format!("Next · {}", self.model().label())
        } else {
            self.model().label()
        };
        let color = match self.model().provider {
            Provider::Claude => 0xffaf85,
            Provider::Codex => 0x83d3be,
        };
        div()
            .id("choose-model")
            .debug_selector(|| "choose-model".into())
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .max_w(relative(0.54))
            .h(px(27.))
            .px(px(8.))
            .rounded(px(7.))
            .bg(rgba(0xffffff0c))
            .child(
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(rgb(color))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(0xe7e5ef))
                    .child(title),
            )
            .child(div().text_color(rgb(0xb9b6c7)).child("⌄"))
            .when(self.checkout.preparing.is_none(), |s| {
                s.cursor_pointer()
                    .hover(|s| s.bg(rgba(0xffffff1a)))
                    .on_click(cx.listener(|this, _, w, cx| this.open_picker(w, cx)))
            })
    }

    pub(super) fn model_overlay(
        &self,
        picker: &Entity<ModelPicker>,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("dismiss-picker")
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x05050a55))
                    .occlude()
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.picker = None;
                        this.focus(w, cx);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .absolute()
                    .left(px(18.))
                    .bottom(px(65.))
                    .right(px(18.))
                    .top(px(14.))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(
                        div()
                            .size_full()
                            .max_w(px(450.))
                            .max_h(px(352.))
                            .occlude()
                            .child(picker.clone()),
                    ),
            )
    }

    fn handoff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((&index, source)) = self.record.sources.last_key_value() else {
            return;
        };
        if self.busy() || (source.session.is_some() && source.model.same_provider(self.model())) {
            return;
        }
        let Some(last) = self.record.session.turns().get(index) else {
            return;
        };
        let mut context = String::from("Context from the previous conversation:\n");
        if let Some(prompt) = &last.prompt {
            context.push_str("Request: ");
            context.push_str(prompt);
            context.push('\n');
        }
        for item in &last.items {
            if let ItemContent::Text(reply) = &item.content {
                context.push_str(reply);
                context.push('\n');
            }
        }
        if context.len() > 8192 {
            context.truncate(context.floor_char_boundary(8192));
            context.push_str("… [truncated]\n");
        }
        context.push('\n');
        let field = self.draft(window, cx);
        let draft = field.read(cx).value();
        if !draft.starts_with(&context) {
            context.push_str(&draft);
            field.update(cx, |field, cx| field.set_value(context, window, cx));
        }
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn handoff_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (&index, last) = self.record.sources.last_key_value()?;
        if self.busy() {
            return None;
        }
        if last.session.is_some() && last.model.same_provider(self.model()) {
            let origin = self.record.origin.as_ref()?;
            if index >= origin.turns {
                return None;
            }
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(rgb(0xc6badf))
                    .flex_shrink_0()
                    .child(div().min_w_0().flex_1().child(format!(
                        "Send to resume the original {} chat",
                        last.model.provider.name()
                    )))
                    .child(button("fresh-session", "Start fresh").on_click(cx.listener(
                        move |this, _, w, cx| {
                            if this.busy()
                                || this.record.sources.last_key_value().map(|(i, _)| *i)
                                    != Some(index)
                            {
                                return;
                            }
                            if let Some(source) = this.record.sources.get_mut(&index) {
                                source.session = None;
                            }
                            this.agent = None;
                            this.error = None;
                            this.save(cx);
                            this.focus(w, cx);
                            cx.notify();
                        },
                    ))),
            );
        }
        Some(
            div()
                .debug_selector(|| "provider-change".into())
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(12.))
                .text_color(rgb(0xc6badf))
                .flex_shrink_0()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(format!("Fresh {} session", self.model().provider.name())),
                )
                .child(
                    button("handoff", "Insert last exchange")
                        .on_click(cx.listener(|this, _, w, cx| this.handoff(w, cx))),
                ),
        )
    }
}
