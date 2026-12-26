use super::{Chat, Model, ModelPicker, Page, Picker, scratch::OpenAccounts};
use crate::{
    effort::{self, Gauge},
    logo,
    model_picker::{Picked, popover},
    press::{Fixed, Press, Serial},
    ui::{self, button},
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
        if self.thread.preparing().is_some() || !matches!(self.page, Page::Chat) {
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
                    this.commands_changed(cx);
                }
                Picked::Effort(level) => {
                    let _ = this.thread.desk(Action::SetEffort(level.clone()));
                }
                Picked::Accounts => {
                    this.close_picker(cx);
                    cx.emit(OpenAccounts);
                    return;
                }
                Picked::Done => {
                    this.picker = None;
                    this.hold();
                    this.focus_draft(w, cx);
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

    pub fn choose_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_conversation();
        self.open_picker(window, cx);
    }

    /// Names the model and effort the next prompt goes to, and opens the panel that sets them.
    /// The permissions are beside it.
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
        container_query(move |room, window, _| {
            let label = match &level {
                Some(level) => format!("{title}, {} effort", effort::name(level)),
                None => title.clone(),
            };
            // The level's name is the first thing to go. The small slider still shows it.
            let rem = window.rem_size();
            let sized = |size: f32| ui::pt(size).to_pixels(rem);
            let named = level.filter(|_| room.width >= sized(420.));
            let pill = div()
                .id("choose-model")
                .debug_selector(|| "choose-model".into())
                .role(Role::Button)
                .aria_label(label)
                .relative()
                .min_w_0()
                .h(ui::pt(30.))
                .flex()
                .items_center()
                .gap(px(7.))
                .pl(px(9.))
                .pr(px(11.))
                .rounded_full()
                .text_size(ui::pt(13.))
                .bg(if picker.is_some() {
                    ui::SELECTED
                } else {
                    ui::HOVER
                })
                .children(picker.as_ref().map(popover))
                .child(logo::mark(model.provider, ui::pt(14.)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui::STRONG)
                        .child(title),
                )
                .when_some(gauge, |pill, gauge| {
                    pill.child(
                        div()
                            .mx(px(2.))
                            .w(px(1.))
                            .h(ui::pt(13.))
                            .flex_shrink_0()
                            .bg(ui::BORDER),
                    )
                    .child(effort::glyph(&gauge))
                })
                .when_some(named, |pill, level| {
                    pill.child(
                        div()
                            .debug_selector(|| "effort-level".into())
                            .flex_shrink_0()
                            .text_color(ui::MUTED)
                            .child(effort::name(&level)),
                    )
                })
                .when(enabled, |pill| {
                    pill.cursor_pointer()
                        .hover(|pill| pill.bg(ui::SELECTED))
                        .acts_on(Fixed)
                        .on_click(move |_, w, cx| {
                            chat.update(cx, |chat, cx| chat.open_picker(w, cx));
                        })
                });
            // Whether an agent asks is worth a word for longer. The model keeps its room, so
            // in a narrow pane the icon is alone.
            let permissions = permissions(room.width >= sized(290.), window);
            div()
                .size_full()
                .flex()
                .gap(GAP)
                .child(pill)
                .child(permissions)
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
            // That emits no change event.
            self.keep_draft(cx);
        }
        self.focus_draft(window, cx);
        cx.notify();
    }

    fn fresh_bar(&self, says: String, index: usize, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED)
            .flex_shrink_0()
            .child(div().min_w_0().flex_1().child(says))
            .child(
                button("fresh-session", "Start fresh")
                    .small()
                    .acts_on(Serial(index))
                    .on_click(cx.listener(|this, &Serial(index), w, cx| {
                        let fresh = this.thread.desk(Action::StartFresh(index));
                        // Another computer that can't be reached says so.
                        this.follow_quiet(cx);
                        if fresh.is_ok() {
                            this.focus_draft(w, cx);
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
        let choice = self.thread.choice();
        let (index, last, lost, imported, goes_on, forgets) = self.thread.read(|thread| {
            let record = thread.record();
            let goes_on = record.resume(&choice).is_some();
            let (&index, last) = record.sources.last_key_value()?;
            let origin = record.origin.as_ref();
            let imported = origin.is_some_and(|origin| index < origin.turns);
            let lost = thread.session_lost();
            let forgets = goes_on && record.forgets();
            (!thread.at_work()).then(|| (index, last.clone(), lost, imported, goes_on, forgets))
        })?;
        if goes_on && !forgets {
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
                .text_size(ui::pt(12.))
                .text_color(ui::MUTED)
                .flex_shrink_0()
                .child(div().min_w_0().flex_1().child(match forgets {
                    true => "The agent doesn’t know the last reply, because it didn’t end".into(),
                    false => format!("Fresh {} session", choice.provider.name()),
                }))
                .child(
                    button("handoff", "Insert last exchange")
                        .small()
                        .acts_on(Serial(index))
                        .on_click(cx.listener(|this, _, w, cx| this.handoff(w, cx))),
                ),
        )
    }
}
