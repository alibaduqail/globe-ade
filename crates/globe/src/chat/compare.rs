//! A comparison is a review of the current draft. Only the final button sends it.
//! The two chats then own their prompts, replies and retries independently.
use super::{Chat, ModelPicker, Page, Picker, permissions, scratch::OpenAccounts};
use crate::{
    effort, glyph, logo,
    model_picker::{Picked, popover},
    models::{self, Catalog, Model},
    press::{Fixed, Subject},
    ui::{self, Tip, button},
};
use globe_core::{
    git,
    runtime::{InteractionMode, Permissions},
};
use globe_engine::{
    history::Record,
    thread::{Action, Message, Refusal, WorkspaceChoice, comparison_model},
};
use gpui::{prelude::*, *};
use gpui_component::input::Enter;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Left,
    Right,
}

impl Subject for Side {}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Choice {
    model: Model,
    effort: Option<String>,
    /// A provider can change what a short name means while the review is open.
    resolved: String,
}

impl Choice {
    fn new(model: Model, chosen: Option<&str>, catalog: &Catalog) -> Self {
        let effort = catalog.level(&model, chosen);
        let resolved = catalog.find(&model).map(|entry| entry.resolved.clone());
        Self {
            model,
            effort,
            resolved: resolved.unwrap_or_default(),
        }
    }

    fn current(&self, catalog: &Catalog) -> bool {
        comparison_model(catalog, &self.model, self.effort.as_deref())
            == Some(self.resolved.as_str())
    }

    fn label(&self, cx: &App) -> String {
        let provider = self.model.provider.name();
        let name = models::name(&self.model, cx);
        match &self.effort {
            Some(level) => format!("{provider} · {name} · {} effort", effort::name(level)),
            None => format!("{provider} · {name}"),
        }
    }
}

/// Lives only while the panel is open. Dropping it cancels the pending lookup.
pub(super) struct Review {
    left: Choice,
    right: Option<Choice>,
    picking: Option<(Side, Entity<ModelPicker>)>,
    pin: Option<Result<git::Pin, String>>,
    _lookup: Task<()>,
}

impl Review {
    pub(super) fn picker_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.picking
            .as_ref()
            .map(|(_, picker)| picker.read(cx).focus_handle(cx))
    }

    fn choice(&self, side: Side) -> Option<&Choice> {
        match side {
            Side::Left => Some(&self.left),
            Side::Right => self.right.as_ref(),
        }
    }

    fn model_button(&self, side: Side, cx: &mut Context<Chat>) -> ui::Button {
        let (id, letter) = match side {
            Side::Left => ("compare-left", "A"),
            Side::Right => ("compare-right", "B"),
        };
        let choice = self.choice(side);
        let name = choice.map_or_else(|| "Choose another model".into(), |choice| choice.label(cx));
        let picker = self.picking.as_ref().filter(|(open, _)| *open == side);
        button(id, format!("{letter} · {name}"))
            .tip(name.clone())
            .w_full()
            .justify_start()
            .gap(px(8.))
            .child(letter)
            .when_some(choice, |button, choice| {
                button.child(logo::mark(choice.model.provider, ui::pt(14.)))
            })
            .child(div().min_w_0().flex_1().truncate().child(name))
            .child(glyph::OPEN.draw(ui::pt(14.), ui::MUTED))
            .children(picker.map(|(_, picker)| popover(picker)))
            .acts_on(side)
            .on_click(
                cx.listener(|chat, &side, window, cx| chat.pick_for_comparison(side, window, cx)),
            )
    }
}

/// Everything a press on Start covers, including the settings that it will replace.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Comparison {
    project: PathBuf,
    pin: git::Pin,
    text: String,
    attempts: [Choice; 2],
    original: (Model, Option<String>, &'static str),
    workspace: WorkspaceChoice,
    plan: bool,
    instructions: Option<bool>,
    own: std::mem::Discriminant<globe_core::runtime::Own>,
}

impl Subject for Comparison {}
impl EventEmitter<Comparison> for Chat {}

impl Chat {
    /// The textarea propagates a submit. Consume it before it falls through to
    /// text input as a newline. Shift+Enter and the model picker keep their keys.
    pub(super) fn with_comparison_keys(&self, root: Div, cx: &mut Context<Self>) -> Div {
        if !matches!(self.picker, Some(Picker::Compare(_))) {
            return root;
        }
        root.on_action(cx.listener(|chat, enter: &Enter, window, cx| {
            if !enter.shift
                && chat
                    .draft_field()
                    .is_some_and(|field| field.focus_handle(cx).is_focused(window))
            {
                cx.stop_propagation();
            } else {
                cx.propagate();
            }
        }))
    }

    fn can_compare(&self, cx: &App) -> bool {
        matches!(self.page, Page::Chat)
            && !self.behind
            && !self.detached
            && self.run_models.is_empty()
            && self.outgoing.is_none()
            && self.opening.is_none()
            && !self.branching
            && !self.bringing()
            && !self.tools.in_use()
            && !self.tools.at_work(cx)
            && self
                .thread
                .read(|thread| thread.repository() && thread.can_compare())
            && !self.in_scratch(cx)
    }

    fn comparison_problem(&self, message: &Message) -> Option<&'static str> {
        if !self.thread.engine().caught_up() {
            Some("Wait for Globe to reconnect before comparing models.")
        } else if self.pictures.adding() || self.pictures.sending() {
            Some("Wait for the attachment to finish.")
        } else if message.text.trim_start().starts_with(['/', '／']) {
            Some("Write a prompt without a slash command to compare models.")
        } else if !message.is_blank() && !message.comparison_text() {
            Some("Remove pictures and pasted files to compare models.")
        } else if self
            .thread
            .read(|t| t.record().permissions == Permissions::Bypass)
        {
            Some("Turn off Full access to compare models.")
        } else {
            None
        }
    }

    pub(super) fn compare_button(&self, cx: &mut Context<Self>) -> Option<ui::Button> {
        if !self.can_compare(cx) {
            return None;
        }
        let why = self.comparison_problem(&self.draft_message(cx));
        Some(
            button("compare-models", "Compare two models")
                .small()
                .quiet()
                .when_some(why, |button, why| button.off(why))
                .acts_on(Fixed)
                .on_click(cx.listener(|chat, _, window, cx| chat.open_comparison(window, cx))),
        )
    }

    fn open_comparison(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some()
            || !self.can_compare(cx)
            || self.comparison_problem(&self.draft_message(cx)).is_some()
        {
            return;
        }
        let catalog = cx.global::<Catalog>();
        let (left, project) = self.thread.read(|thread| {
            let record = thread.record();
            (
                Choice::new(thread.model(catalog), record.effort.as_deref(), catalog),
                record.project.clone(),
            )
        });
        let lookup = cx.spawn(async move |this, cx| {
            let pin = cx
                .background_spawn(async move { git::comparison_pin(&project) })
                .await;
            let _ = this.update(cx, |chat, cx| {
                if let Some(Picker::Compare(review)) = &mut chat.picker {
                    review.pin = Some(pin);
                    cx.notify();
                }
            });
        });
        self.picker = Some(Picker::Compare(Box::new(Review {
            left,
            right: None,
            picking: None,
            pin: None,
            _lookup: lookup,
        })));
        self.hold();
        self.focus_draft(window, cx);
        cx.notify();
    }

    fn pick_for_comparison(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Picker::Compare(review)) = &mut self.picker else {
            return;
        };
        let choice = review.choice(side);
        let model = choice.unwrap_or(&review.left).model.clone();
        let effort = choice.and_then(|choice| choice.effort.clone());
        let picker = cx.new(|cx| ModelPicker::new(model, window, cx).with_effort(effort));
        Self::subscribe_here(
            cx,
            &picker,
            window,
            |chat, source, picked: &Picked, window, cx| {
                let Some(Picker::Compare(review)) = &mut chat.picker else {
                    return;
                };
                let Some((side, open)) = &review.picking else {
                    return;
                };
                if open != source {
                    return;
                }
                let choice = review.choice(*side);
                let (model, effort) = match picked {
                    // The comparison picker chooses exactly one model per side.
                    Picked::Models(_) => return,
                    Picked::Model(model) => {
                        (model.clone(), choice.and_then(|c| c.effort.as_deref()))
                    }
                    Picked::Effort(level) => (
                        choice.unwrap_or(&review.left).model.clone(),
                        Some(level.as_str()),
                    ),
                    Picked::Done => {
                        review.picking = None;
                        chat.focus_draft(window, cx);
                        cx.notify();
                        return;
                    }
                    Picked::Accounts => {
                        chat.close_picker(cx);
                        cx.emit(OpenAccounts);
                        return;
                    }
                };
                let choice = Choice::new(model, effort, cx.global::<Catalog>());
                match side {
                    Side::Left => review.left = choice,
                    Side::Right => review.right = Some(choice),
                }
                cx.notify();
            },
        )
        .detach();
        review.picking = Some((side, picker));
        self.focus(window, cx);
        cx.notify();
    }

    fn reviewed(&self, review: &Review, cx: &App) -> Result<Comparison, &'static str> {
        if !self.can_compare(cx) {
            return Err("Start from a new, idle Git thread.");
        }
        let message = self.draft_message(cx);
        if let Some(why) = self.comparison_problem(&message) {
            return Err(why);
        }
        if message.is_blank() {
            return Err("Write a prompt above.");
        }
        let right = review.right.as_ref().ok_or("Choose a second model.")?;
        let left = &review.left;
        let catalog = cx.global::<Catalog>();
        if !left.current(catalog) || !right.current(catalog) {
            return Err("Choose listed Claude Code or Codex models and effort levels.");
        }
        if left.model == right.model
            || (left.model.same_provider(&right.model)
                && !left.resolved.is_empty()
                && left.resolved == right.resolved)
        {
            return Err("Choose two different models.");
        }
        if review.picking.is_some() {
            return Err("Finish choosing a model.");
        }
        let pin = review
            .pin
            .as_ref()
            .and_then(|pin| pin.as_ref().ok())
            .ok_or("Check the base commit.")?;
        Ok(self.thread.read(|thread| {
            let record = thread.record();
            Comparison {
                project: record.project.clone(),
                pin: pin.clone(),
                text: message.text,
                attempts: [left.clone(), right.clone()],
                original: (
                    thread.choice().clone(),
                    record.effort.clone(),
                    permissions::name(record.permissions),
                ),
                workspace: thread.workspace_choice(),
                plan: record.interaction == InteractionMode::Plan,
                instructions: thread.instructions(),
                own: std::mem::discriminant(&catalog.own()),
            }
        }))
    }

    pub(super) fn comparison_view(&self, review: &Review, cx: &mut Context<Self>) -> Div {
        let checked = self.reviewed(review, cx);
        let reason = checked.as_ref().err().copied();
        let base = match &review.pin {
            Some(Ok(pin)) => base_line(pin, "Both copies start at").into_any_element(),
            Some(Err(error)) => div()
                .id("compare-error")
                .debug_selector(|| "compare-error".into())
                .max_h(ui::pt(54.))
                .overflow_y_scroll()
                .text_color(ui::DANGER)
                .child(error.clone())
                .into_any_element(),
            None => div().child("Reading the base commit…").into_any_element(),
        };
        let note = "Both runs use Supervised permissions with plan mode off. Each counts toward provider usage. Only committed files are included.";
        let start = button("compare-start", "Start 2 runs")
            .main()
            .when_some(reason, |button, why| button.off(why))
            .acts_on(checked.ok())
            .on_click(cx.listener(|_, pair: &Option<Comparison>, _, cx| {
                if let Some(pair) = pair {
                    cx.emit(pair.clone());
                }
            }));
        div()
            .debug_selector(|| "compare-review".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED)
            .child(review.model_button(Side::Left, cx))
            .child(review.model_button(Side::Right, cx))
            .child(base)
            .child(
                ui::said("compare-usage", Role::Label, note)
                    .debug_selector(|| "compare-usage".into())
                    .child(note),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(6.))
                    .when_some(
                        reason.filter(|_| {
                            review.right.is_some()
                                && review.picking.is_none()
                                && matches!(review.pin, Some(Ok(_)))
                        }),
                        |row, reason| {
                            row.child(
                                ui::said("compare-reason", Role::Status, reason)
                                    .min_w_0()
                                    .flex_1()
                                    .text_color(ui::WARNING)
                                    .child(reason),
                            )
                        },
                    )
                    .child(
                        button("compare-cancel", "Cancel")
                            .quiet()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|chat, _, window, cx| {
                                chat.close_picker(cx);
                                chat.focus_draft(window, cx);
                            })),
                    )
                    .child(start),
            )
    }
}

pub(super) fn base_line(pin: &git::Pin, title: &str) -> Stateful<Div> {
    let commit = pin.commit.get(..12).unwrap_or(&pin.commit);
    let label = format!("{title} {} · {}", pin.commit, pin.branch);
    let short = format!("{title} {commit} · {}", pin.branch);
    ui::said("comparison-base", Role::Label, &label)
        .debug_selector(|| "comparison-base".into())
        .truncate()
        .text_size(ui::pt(12.))
        .text_color(ui::STRONG)
        .tooltip(Tip::view(label))
        .child(short)
}

impl Comparison {
    /// Check the review again when the shell receives the event. Nothing has been
    /// sent yet, and we haven't created a second thread.
    pub(crate) fn current(&self, chat: &Chat, project: &Path, cx: &App) -> bool {
        self.project == project
            && matches!(&chat.picker, Some(Picker::Compare(review))
                if chat.reviewed(review, cx).as_ref() == Ok(self))
    }

    /// A missing host cannot acknowledge the first attempt. In that case
    /// leave the original draft in place and do not create a second pane.
    pub(crate) fn start_first(
        &self,
        left: &Entity<Chat>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Record> {
        let [first, second] = &self.attempts;
        let accepted = left.update(cx, |chat, cx| {
            chat.close_picker(cx);
            chat.keep_draft(cx);
            let action = Action::SubmitComparison {
                message: self.text.clone().into(),
                model: first.model.clone(),
                effort: first.effort.clone(),
                pin: self.pin.clone(),
            };
            chat.launch_attempt("A", first, action, window, cx)
        });
        accepted.then(|| {
            Record::comparison_draft(
                self.project.clone(),
                self.text.clone(),
                second.model.clone(),
                second.effort.clone(),
                self.pin.clone(),
            )
        })
    }

    pub(crate) fn start_second(&self, right: &Entity<Chat>, window: &mut Window, cx: &mut App) {
        let second = &self.attempts[1];
        right.update(cx, |chat, cx| {
            chat.give_draft(&self.text, window, cx);
            // The second record is already pinned. Use the same path as
            // an individual retry, which verifies the pin again on the host.
            let action = Action::Submit(self.text.clone().into());
            chat.launch_attempt("B", second, action, window, cx);
        });
    }
}

impl Chat {
    fn launch_attempt(
        &mut self,
        letter: &str,
        choice: &Choice,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let title = self.thread.read(|thread| {
            let record = thread.record();
            record.untitled().then(|| record.heading().into_owned())
        });
        let sent = self.send_draft(window, cx, |_| action.clone());
        let accepted = sent.is_ok() || self.thread.read(|t| t.comparison_pin().is_some());
        if matches!(sent, Err(Refusal::SettingsChanged | Refusal::Outdated)) {
            let _ = self.thread.desk(Action::Report(
                "This draft or its settings changed. Review this run before sending.".into(),
            ));
        } else if let Some(title) = title.filter(|_| accepted) {
            let name = models::name(&choice.model, cx);
            let _ = self
                .thread
                .desk(Action::Rename(format!("{letter} · {name} · {title}")));
        }
        self.follow_quiet(cx);
        cx.notify();
        accepted
    }
}
