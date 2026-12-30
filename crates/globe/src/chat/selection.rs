use super::{Chat, Model, ModelPicker, Page, Picker, scratch::OpenAccounts};
use crate::{
    effort::{self, Gauge},
    glyph, logo,
    model_picker::{Picked, popover},
    models::{self, Catalog},
    press::{Fixed, Press, Subject},
    ui::{self, button},
};
use globe_engine::thread::{Action, Done, Thread};
use gpui::{prelude::*, *};

/// Space between the model and the permissions.
const GAP: Pixels = px(6.);

#[derive(Clone, Hash)]
struct HandoffTarget {
    index: usize,
    choice: Model,
    sharing: bool,
}

impl Subject for HandoffTarget {}

impl HandoffTarget {
    fn current(&self, thread: &Thread) -> bool {
        thread.record().sources.last_key_value().map(|(&i, _)| i) == Some(self.index)
            && thread.choice() == &self.choice
            && thread.shares_history() == self.sharing
    }
}

enum Handoff {
    Resume,
    StartFresh(String),
    Insert {
        says: String,
        blocked: Option<&'static str>,
    },
}

impl Chat {
    /// The model the next prompt goes to, as shown beside Send.
    pub(crate) fn model(&self, cx: &App) -> Model {
        let catalog = cx.global::<Catalog>();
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
        if self.on_board() || self.thread.preparing().is_some() || !matches!(self.page, Page::Chat)
        {
            return;
        }
        let model = self.model(cx);
        let effort = self.thread.read(|thread| thread.record().effort.clone());
        let picker = cx.new(|cx| {
            let picker = ModelPicker::new(model, window, cx).with_effort(effort);
            if self.can_choose_runs(cx) {
                picker.with_runs(self.run_models.clone())
            } else {
                picker
            }
        });
        Self::subscribe_here(cx, &picker, window, |this, source, pick: &Picked, w, cx| {
            if !matches!(&this.picker, Some(Picker::Model(open)) if open == source) {
                return;
            }
            match pick {
                Picked::Model(model) => {
                    this.expect_same_models(cx);
                    if this.thread.desk(Action::SetModel(model.clone())).is_ok() {
                        this.run_models.clear();
                    }
                    this.commands_changed(cx);
                }
                Picked::Models(models) => this.choose_runs(models, w, cx),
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

    fn can_adjust_effort(&self, cx: &App) -> bool {
        self.can_open_tool(cx)
            && !self.on_board()
            && self.picker.is_none()
            && self.rewriting.is_none()
            && !self.bringing()
            && self.asked.is_none()
            && self.thread.request_id().is_none()
            && !self
                .draft_field()
                .is_some_and(|draft| draft.read(cx).is_composing())
            && cx.global::<Catalog>().check_policy(&self.model(cx)).is_ok()
    }

    pub(crate) fn choose_effort(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_adjust_effort(cx) {
            return false;
        }
        self.choose_model(window, cx);
        let Some(Picker::Model(picker)) = &self.picker else {
            return false;
        };
        picker.update(cx, |picker, cx| picker.focus_effort(cx));
        true
    }

    pub(crate) fn step_effort(&mut self, up: bool, cx: &mut Context<Self>) -> bool {
        if !self.can_adjust_effort(cx) || !self.run_models.is_empty() {
            return false;
        }
        let chosen = self.thread.read(|t| t.record().effort.clone());
        let Ok(gauge) = Gauge::read(&self.model(cx), chosen.as_deref(), cx) else {
            return false;
        };
        let n = gauge.levels.len();
        if n < 2 {
            return false;
        }
        let lit = gauge.lit();
        let next = if up {
            lit % n
        } else {
            (lit.max(1) + n - 2) % n
        };
        if self
            .thread
            .desk(Action::SetEffort(gauge.levels[next].clone()))
            .is_ok()
        {
            self.follow_quiet(cx);
        }
        true
    }

    /// Names the model and effort the next prompt goes to, and opens the panel that sets them.
    /// The permissions are beside it.
    pub(super) fn selector(&self, cx: &mut Context<Self>) -> ContainerQuery {
        let model = self.model(cx);
        let mut title = models::name(&model, cx);
        let catalog = cx.global::<Catalog>();
        let other = |thread: &Thread| {
            thread.busy() && thread.resolve(catalog, thread.active_choice()) != model
        };
        if self.thread.read(other) {
            title = format!("Next · {title}");
        }
        let effort = self.thread.read(|thread| thread.record().effort.clone());
        let gauge = Gauge::read(&model, effort.as_deref(), cx)
            .ok()
            .filter(|gauge| gauge.level.is_some());
        let level = gauge.as_ref().and_then(|gauge| gauge.level.clone());
        let picker = match &self.picker {
            Some(Picker::Model(picker)) => Some(picker.clone()),
            _ => None,
        };
        let permissions = self.permissions_button(cx);
        let compare = self.compare_button(cx);
        let minimum = if compare.is_some() { 118. } else { 78. };
        let enabled = self.thread.preparing().is_none();
        let chat = cx.entity();
        container_query(move |room, window, _| {
            let label = match &level {
                Some(level) => format!("{title}, {} effort", effort::name(level)),
                None => title.clone(),
            };
            // Drop the effort name first, then use the model icon in the narrowest panes.
            let rem = window.rem_size();
            let sized = |size: f32| ui::pt(size).to_pixels(rem);
            let compact = room.width < sized(530.);
            let available = match &compare {
                Some(_) => room.width - sized(if compact { 30. } else { 140. }) - GAP,
                None => room.width,
            };
            let named = level.filter(|_| available >= sized(420.));
            let icon_only = available < sized(120.);
            let pill = div()
                .id("choose-model")
                .debug_selector(|| "choose-model".into())
                .role(Role::Button)
                .aria_label(label.clone())
                .when(icon_only && picker.is_none(), |pill| {
                    pill.tooltip(ui::Tip::view(label))
                })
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
                .when(!icon_only, |pill| {
                    pill.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::STRONG)
                            .child(title),
                    )
                })
                .when_some(gauge.filter(|_| !icon_only), |pill, gauge| {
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
            let permissions = permissions(available >= sized(232.), window);
            div()
                .size_full()
                .flex()
                .items_center()
                .gap(GAP)
                .child(pill)
                .child(permissions)
                .when_some(compare, |row, compare| {
                    row.child(compare.when(compact, |button| button.icon(glyph::SPLIT)))
                })
        })
        .min_w(ui::pt(minimum))
    }

    fn handoff(&mut self, target: &HandoffTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.pictures.sending() || self.outgoing.is_some() {
            return;
        }
        let draft = self.draft_value(cx);
        let context = self.thread.read(|thread| {
            let record = thread.record();
            if !target.current(thread)
                || record.draft != draft.as_ref()
                || thread.at_work()
                || thread.handoff_blocked().is_some()
            {
                return None;
            }
            Some(thread.handoff())
        });
        let Some(context) = context else {
            return;
        };
        if let Some(context) = context {
            self.draft(window, cx).update(cx, |field, cx| {
                field.set_selected_range(0..0, cx);
                field.insert(context, window, cx);
                let end = field.value().len();
                field.set_selected_range(end..end, cx);
            });
        } else {
            let _ = self.thread.desk(Action::Report(
                "No conversation text fits in this draft. Add the details you need by hand.".into(),
            ));
        }
        self.focus_draft(window, cx);
        cx.notify();
    }

    pub(super) fn handoff_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.pictures.sending() || self.outgoing.is_some() {
            return None;
        }
        if self.thread.read(|thread| {
            let record = thread.record();
            record.unsent() && record.side_chat_parent().is_some() && thread.shares_history()
        }) {
            let model = self.model(cx);
            let provider = if model.backend.is_some() {
                models::name(&model, cx)
            } else {
                model.provider.name().to_owned()
            };
            let note = format!("Sending shares excerpts of the main chat with {provider}.");
            return Some(
                div()
                    .debug_selector(|| "side-chat-destination".into())
                    .text_size(ui::pt(12.))
                    .text_color(ui::MUTED)
                    .child(note),
            );
        }
        let (subject, action) = self.thread.read(|thread| {
            let record = thread.record();
            if thread.at_work() || !record.opened() || record.board_agent().is_some() {
                return None;
            }
            let (&index, _) = record.sources.last_key_value()?;
            let choice = thread.choice();
            let resumes = record.resume(choice).is_some();
            let lost = thread.session_lost();
            let recovery = thread.needs_fresh_context();
            let imported = record
                .origin
                .as_ref()
                .is_some_and(|origin| index < origin.turns);
            let subject = HandoffTarget {
                index,
                choice: choice.clone(),
                sharing: thread.shares_history(),
            };
            if resumes && !lost && !recovery && !record.forgets() && !imported {
                return Some((subject, Handoff::Resume));
            }
            let provider = match &choice.backend {
                Some(_) => models::name(choice, cx),
                None => choice.provider.name().to_owned(),
            };
            let action = if resumes && (lost || (!recovery && !record.forgets())) {
                let says = if lost {
                    format!("{provider} can’t resume this session")
                } else {
                    format!("Send to resume the original {provider} chat")
                };
                Handoff::StartFresh(says)
            } else {
                let blocked = thread.handoff_blocked();
                let says = match blocked {
                    Some(reason) => reason.into(),
                    None if recovery => format!("Context full · New {provider} session"),
                    None if resumes && !subject.sharing => {
                        format!("{provider} is missing the unfinished reply")
                    }
                    None if resumes => format!("{provider} will get the unfinished work"),
                    None if subject.sharing => format!("Sharing history with {provider}"),
                    None => format!("New {provider} session"),
                };
                Handoff::Insert { says, blocked }
            };
            Some((subject, action))
        })?;
        let label = "Share history with providers and tools";
        let toggle = ui::switch("handoff-toggle", label, subject.sharing)
            .tip("Share earlier messages with new sessions, side chats and agent tools, even with another provider. Tasks and threads this agent starts inherit sharing. Project access for paired clients is separate.")
            .acts_on(subject.clone())
            .on_click(cx.listener(|this, target: &HandoffTarget, w, cx| {
                let action = Action::SetHistory {
                    index: target.index,
                    enabled: !target.sharing,
                };
                if this.thread.read(|thread| target.current(thread))
                    && this.thread.desk(action).is_ok()
                {
                    this.follow_quiet(cx);
                    this.focus_draft(w, cx);
                    cx.notify();
                }
            }));
        let bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED)
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(ui::pt(105.))
                    .items_center()
                    .gap(px(6.))
                    .child(toggle)
                    .child(div().min_w_0().child(label)),
            );
        let notice = |says: String| div().min_w(ui::pt(86.)).flex_1().child(says);
        Some(match action {
            Handoff::Resume => bar,
            Handoff::StartFresh(says) => bar.child(notice(says)).child(
                button("fresh-session", "Start fresh")
                    .small()
                    .acts_on(subject)
                    .on_click(cx.listener(|this, target: &HandoffTarget, w, cx| {
                        if !this.thread.read(|thread| target.current(thread)) {
                            return;
                        }
                        let fresh = this.thread.desk(Action::StartFresh(target.index));
                        if fresh.is_ok() {
                            this.follow_quiet(cx);
                            this.focus_draft(w, cx);
                            cx.notify();
                        }
                    })),
            ),
            Handoff::Insert { says, blocked } => {
                let title = if subject.sharing {
                    "Insert history"
                } else {
                    "Insert last exchange"
                };
                let review = button("handoff", title)
                    .small()
                    .tip("Insert editable text into this draft without changing your sharing preference.")
                    .when_some(blocked, |button, reason| button.off(reason))
                    .acts_on(subject)
                    .on_click(cx.listener(Self::handoff));
                bar.debug_selector(|| "provider-change".into())
                    .child(notice(says))
                    .child(review)
            }
        })
    }
}
