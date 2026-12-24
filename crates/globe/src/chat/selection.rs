use super::{Changed, Chat, Model, ModelPicker, Page, Picker, Provider, permissions, view::button};
use crate::{
    effort::{self, Gauge},
    logo,
    model_picker::{Picked, popover},
    models::{self, Catalog},
    press::{Fixed, Press, Serial},
};
use globe_core::session::ItemContent;
use gpui::{prelude::*, *};

/// Space between the model and the permissions.
const GAP: Pixels = px(6.);

impl Chat {
    /// The saved choice, which may leave the model to the provider. See [`Self::model`].
    pub(super) fn choice(&self) -> &Model {
        self.record.model.as_ref().unwrap_or(&self.default_model)
    }

    /// The model the next prompt goes to, as shown beside Send.
    pub(crate) fn model(&self, cx: &App) -> Model {
        self.resolve(self.choice(), cx)
    }

    /// A thread that never named a model stays on the one that answered last.
    fn resolve(&self, choice: &Model, cx: &App) -> Model {
        let catalog = cx.global::<Catalog>();
        if choice.id.is_none()
            && let Some(last) = self.record.sources.values().next_back()
            && last.model.same_provider(choice)
            && let Some(model) = catalog.running(choice, &last.resolved)
        {
            return model;
        }
        catalog.settle(choice)
    }

    /// The effort the next prompt runs at, as shown beside its model.
    pub(super) fn level(&self, cx: &App) -> Option<String> {
        cx.global::<Catalog>()
            .level(&self.model(cx), self.record.effort.as_deref())
    }

    pub(super) fn active_choice(&self) -> &Model {
        self.agent
            .as_ref()
            .map_or_else(|| self.choice(), |a| &a.model)
    }

    pub(super) fn active_provider(&self) -> Provider {
        self.active_choice().provider
    }

    pub fn set_space_default(&mut self, default: Model, cx: &mut Context<Self>) {
        if self.default_model != default {
            self.default_model = default;
            self.picker = None;
            cx.notify();
        }
    }

    pub(super) fn missing_provider(&mut self, cx: &mut Context<Self>) {
        self.error = Some(format!(
            "{} is missing. Open Settings → AI subscriptions to install it.",
            self.choice().provider.name()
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
        let model = self.model(cx);
        let effort = self.record.effort.clone();
        let picker = cx.new(|cx| ModelPicker::new(model, window, cx).with_effort(effort));
        cx.subscribe_in(&picker, window, |this, source, pick: &Picked, w, cx| {
            if !matches!(&this.picker, Some(Picker::Model(open)) if open == source) {
                return;
            }
            match pick {
                Picked::Model(model) => {
                    let old = this.model(cx);
                    this.record.model = Some(model.clone());
                    if *model != old {
                        this.queue.paused = true;
                    }
                }
                Picked::Effort(level) => this.record.effort = Some(level.clone()),
                Picked::Done => {
                    this.picker = None;
                    this.focus(w, cx);
                    cx.notify();
                    return;
                }
            }
            this.error = None;
            this.save(cx);
            cx.emit(Changed);
            cx.notify();
        })
        .detach();
        self.picker = Some(Picker::Model(picker));
        self.focus(window, cx);
        cx.notify();
    }

    pub fn close_picker(&mut self, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            cx.notify();
        }
    }

    pub fn choose_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_conversation();
        self.open_picker(window, cx);
    }

    /// Names the model and effort the next prompt goes to, and opens the panel that sets them.
    /// A new thread's permissions are beside it.
    pub(super) fn selector(&self, cx: &mut Context<Self>) -> ContainerQuery {
        let model = self.model(cx);
        let mut title = models::name(&model, cx);
        if self.busy() && self.resolve(self.active_choice(), cx) != model {
            title = format!("Next · {title}");
        }
        let gauge = Gauge::read(&model, self.record.effort.as_deref(), cx)
            .ok()
            .filter(|gauge| gauge.level.is_some());
        let level = gauge.as_ref().and_then(|gauge| gauge.level.clone());
        let picker = match &self.picker {
            Some(Picker::Model(picker)) => Some(picker.clone()),
            _ => None,
        };
        let permissions = self.permissions_button(cx);
        let enabled = self.checkout.preparing.is_none();
        let chat = cx.entity();
        container_query(move |room, window, cx| {
            let label = match &level {
                Some(level) => format!("{title}, {} effort", effort::name(level)),
                None => title.clone(),
            };
            // The level's name is the first thing to go. The small slider still shows it.
            let taken = match &permissions {
                Some(_) => permissions::SMALL + GAP,
                None => Pixels::ZERO,
            };
            let named = level.filter(|_| room.width - taken >= px(250.));
            let pill = div()
                .id("choose-model")
                .debug_selector(|| "choose-model".into())
                .role(Role::Button)
                .aria_label(label)
                .relative()
                .min_w_0()
                .h(px(30.))
                .flex()
                .items_center()
                .gap(px(7.))
                .pl(px(9.))
                .pr(px(11.))
                .rounded_full()
                .text_size(px(13.))
                .bg(rgba(if picker.is_some() {
                    0xffffff1a
                } else {
                    0xffffff0d
                }))
                .children(picker.as_ref().map(popover))
                .child(logo::mark(model.provider, px(14.)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0xf0edf7))
                        .child(title),
                )
                .when_some(gauge, |pill, gauge| {
                    pill.child(
                        div()
                            .mx(px(2.))
                            .w(px(1.))
                            .h(px(13.))
                            .flex_shrink_0()
                            .bg(rgba(0xffffff26)),
                    )
                    .child(effort::glyph(&gauge, cx))
                })
                .when_some(named, |pill, level| {
                    pill.child(
                        div()
                            .debug_selector(|| "effort-level".into())
                            .flex_shrink_0()
                            .text_color(rgb(0xbdb8cb))
                            .child(effort::name(&level)),
                    )
                })
                .when(enabled, |pill| {
                    pill.cursor_pointer()
                        .hover(|pill| pill.bg(rgba(0xffffff1a)))
                        .acts_on(Fixed)
                        .on_click(move |_, w, cx| {
                            chat.update(cx, |chat, cx| chat.open_picker(w, cx));
                        })
                });
            // The model keeps its room, so the permissions show their icon alone in a narrow pane.
            let permissions = permissions.map(|button| button(room.width >= px(420.), window));
            div()
                .size_full()
                .flex()
                .gap(GAP)
                .child(pill)
                .children(permissions)
        })
    }

    fn handoff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((&index, source)) = self.record.sources.last_key_value() else {
            return;
        };
        if self.busy() || (source.session.is_some() && source.model.same_provider(self.choice())) {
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
        if last.session.is_some() && last.model.same_provider(self.choice()) {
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
                    .child(
                        button("fresh-session", "Start fresh")
                            .acts_on(Serial(index))
                            .on_click(cx.listener(|this, &Serial(index), w, cx| {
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
                            })),
                    ),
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
                        .child(format!("Fresh {} session", self.choice().provider.name())),
                )
                .child(
                    button("handoff", "Insert last exchange")
                        .acts_on(Serial(index))
                        .on_click(cx.listener(|this, _, w, cx| this.handoff(w, cx))),
                ),
        )
    }
}
