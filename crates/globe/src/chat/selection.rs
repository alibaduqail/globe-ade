use super::{Chat, Model, ModelPicker, Page, Picker, permissions, view::button};
use crate::{
    effort::{self, Gauge},
    logo,
    model_picker::{Picked, popover},
    press::{Fixed, Press, Serial},
};
use globe_engine::thread::{Action, Done, Thread};
use gpui::{prelude::*, *};

/// Space between the model and the permissions.
const GAP: Pixels = px(6.);

const WITHOUT_SESSION: &str = "Go on without the old session";

impl Chat {
    /// The model the next prompt goes to, as shown beside Send.
    pub(crate) fn model(&self, cx: &App) -> Model {
        let catalog = self.catalog(cx);
        self.thread.read(|thread| thread.model(catalog))
    }

    pub fn set_space_default(&mut self, default: Model, cx: &mut Context<Self>) {
        if self.thread.desk(Action::SetDefault(default)) == Ok(Done::Yes) {
            self.picker = None;
            self.hold();
            cx.notify();
        }
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread.archived()
            || self.thread.preparing().is_some()
            || !matches!(self.page, Page::Chat)
        {
            return;
        }
        let model = self.model(cx);
        let effort = self.thread.read(|thread| thread.record().effort.clone());
        let picker = cx.new(|cx| {
            ModelPicker::new(model, self.computer.clone(), window, cx).with_effort(effort)
        });
        cx.subscribe_in(&picker, window, |this, source, pick: &Picked, w, cx| {
            if !matches!(&this.picker, Some(Picker::Model(open)) if open == source) {
                return;
            }
            match pick {
                Picked::Model(model) => {
                    this.expect_same_models(cx);
                    let _ = this.thread.desk(Action::SetModel(model.clone()));
                }
                Picked::Effort(level) => {
                    let _ = this.thread.desk(Action::SetEffort(level.clone()));
                }
                Picked::Done => {
                    this.picker = None;
                    this.hold();
                    this.focus(w, cx);
                    cx.notify();
                    return;
                }
            }
            this.follow_quiet(cx);
        })
        .detach();
        self.picker = Some(Picker::Model(picker));
        self.hold();
        self.focus(window, cx);
        cx.notify();
    }

    pub fn close_picker(&mut self, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.hold();
            cx.notify();
        }
    }

    /// Names the model and effort the next prompt goes to, and opens the panel that sets them.
    /// A new thread's permissions are beside it.
    pub(super) fn selector(&self, cx: &mut Context<Self>) -> ContainerQuery {
        let model = self.model(cx);
        let catalog = self.catalog(cx);
        let mut title = catalog.name(&model);
        let other = |thread: &Thread| {
            thread.busy() && thread.resolve(catalog, thread.active_choice()) != model
        };
        if self.thread.read(other) {
            title = format!("Next · {title}");
        }
        let effort = self.thread.read(|thread| thread.record().effort.clone());
        let gauge = Gauge::read(&model, effort.as_deref(), catalog)
            .ok()
            .filter(|gauge| gauge.level.is_some());
        let level = gauge.as_ref().and_then(|gauge| gauge.level.clone());
        let picker = match &self.picker {
            Some(Picker::Model(picker)) => Some(picker.clone()),
            _ => None,
        };
        let permissions = self.permissions_button(cx);
        let enabled = self.thread.preparing().is_none();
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
        let Some(mut context) = self.thread.read(Thread::handoff) else {
            return;
        };
        let field = self.draft(window, cx);
        let draft = field.read(cx).value();
        if !draft.starts_with(&context) {
            context.push_str(&draft);
            field.update(cx, |field, cx| field.set_value(context, window, cx));
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn fresh_bar(&self, says: String, index: usize, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(rgb(0xc6badf))
            .flex_shrink_0()
            .child(div().min_w_0().flex_1().child(says))
            .child(
                button("fresh-session", "Start fresh")
                    .acts_on(Serial(index))
                    .on_click(cx.listener(|this, &Serial(index), w, cx| {
                        let fresh = this.thread.desk(Action::StartFresh(index));
                        // Another computer that can't be reached says so.
                        this.follow_quiet(cx);
                        if fresh.is_ok() {
                            this.focus(w, cx);
                            cx.notify();
                        }
                    })),
            )
    }

    pub(super) fn handoff_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.computer.is_some() {
            // All that another computer says of a session is that it is lost.
            let turn = self.thread.read(|thread| {
                let lost = thread.session_lost() && !thread.busy();
                lost.then(|| thread.record().session.turns().len())
            })?;
            let offered = self.allows(&Action::StartFresh(turn));
            return offered.then(|| self.fresh_bar(WITHOUT_SESSION.into(), turn, cx));
        }
        let (index, last, lost, imported) = self.thread.read(|thread| {
            let record = thread.record();
            let (&index, last) = record.sources.last_key_value()?;
            let origin = record.origin.as_ref();
            let imported = origin.is_some_and(|origin| index < origin.turns);
            (!thread.busy()).then(|| (index, last.clone(), thread.session_lost(), imported))
        })?;
        let choice = self.thread.choice();
        if last.session.is_some() && last.model.same_provider(&choice) {
            if !lost && !imported {
                return None;
            }
            let says = match lost {
                true => WITHOUT_SESSION.into(),
                false => format!(
                    "Send to resume the original {} chat",
                    last.model.provider.name()
                ),
            };
            return Some(self.fresh_bar(says, index, cx));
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
                        .child(format!("Fresh {} session", choice.provider.name())),
                )
                .child(
                    button("handoff", "Insert last exchange")
                        .acts_on(Serial(index))
                        .on_click(cx.listener(|this, _, w, cx| this.handoff(w, cx))),
                ),
        )
    }
}
