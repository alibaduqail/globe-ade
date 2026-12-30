use super::{Pending, Server};
use crate::{
    glyph,
    press::Subject,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Escape, InputEvent, Textarea, TextareaState};
use std::sync::Arc;
use t3_client::{Command, QueueChange, Queued, Steering, SteeringTarget, ThreadSummary};

struct Observed {
    thread: Arc<ThreadSummary>,
    rows: Vec<Arc<Queued>>,
}

pub(super) struct Edit {
    observed: Arc<Observed>,
    run: String,
    field: Entity<TextareaState>,
}

#[derive(Hash)]
enum Action {
    Edit,
    Start,
    Cancel,
    Move(Option<String>),
    Steer(SteeringTarget),
}

impl Subject for Action {}
impl Subject for Queued {}

impl Server {
    fn current_queue(&self, observed: &Observed) -> bool {
        self.summary().is_some_and(|t| {
            t.id == observed.thread.id
                && t.active_run_id == observed.thread.active_run_id
                && t.model_selection == observed.thread.model_selection
        }) && self
            .detail
            .as_ref()
            .is_some_and(|d| d.id == observed.thread.id && d.queue == observed.rows)
    }

    fn change_queue(&mut self, observed: &Observed, change: QueueChange, cx: &mut Context<Self>) {
        if self.pending.is_some() || self.background || !self.can_operate() {
            return;
        }
        if !self.current_queue(observed) {
            self.problem = Some(t3_client::Error::StaleSelection.to_string());
            cx.notify();
            return;
        }
        let editing = matches!(change, QueueChange::Edit { .. });
        let thread = observed.thread.clone();
        if self.send(Command::Queue {
            thread: thread.clone(),
            observed: observed.rows.clone(),
            change,
        }) {
            self.pending = Some(if editing {
                Pending::QueueEdit(thread.id.clone())
            } else {
                Pending::Action(thread.id.clone())
            });
        }
        cx.notify();
    }

    fn queue_action(
        &mut self,
        observed: Arc<Observed>,
        (row, action): &(Queued, Action),
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending.is_some()
            || self.queue_edit.is_some()
            || self.background
            || !self.can_operate()
            || !self.current_queue(&observed)
        {
            return;
        }
        let run = row.id.clone();
        let change = match action {
            Action::Cancel => QueueChange::Cancel(run),
            Action::Start => QueueChange::Start(run),
            Action::Move(before) => QueueChange::MoveBefore {
                run,
                before: before.clone(),
            },
            Action::Steer(target) => QueueChange::Steer {
                run,
                target: target.clone(),
            },
            Action::Edit => {
                let field = cx.new(|cx| {
                    TextareaState::new(w, cx)
                        .auto_grow(1, 4)
                        .submit_on_enter(true)
                        .default_value(row.message.text.clone())
                });
                cx.subscribe_in(&field, w, |s, field, event: &InputEvent, w, cx| {
                    if !s
                        .queue_edit
                        .as_ref()
                        .is_some_and(|editing| editing.field == *field)
                    {
                        return;
                    }
                    match event {
                        InputEvent::PressEnter { shift: false, .. } => {
                            s.finish_queue_edit(true, w, cx)
                        }
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    }
                })
                .detach();
                field.focus_handle(cx).focus(w, cx);
                self.queue_edit = Some(Edit {
                    observed,
                    run,
                    field,
                });
                cx.notify();
                return;
            }
        };
        self.change_queue(&observed, change, cx);
    }

    fn finish_queue_edit(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.queue_edit else { return };
        if self.pending.is_some() {
            return;
        }
        if !save {
            self.queue_edit = None;
            self.focus(w, cx);
            cx.notify();
            return;
        }
        let text = edit.field.read(cx).value().to_string();
        if !text.trim().is_empty() {
            self.change_queue(
                &edit.observed.clone(),
                QueueChange::Edit {
                    run: edit.run.clone(),
                    text,
                },
                cx,
            );
        }
    }

    fn queue_editor(&self, edit: &Edit, cx: &Context<Self>) -> Div {
        let stale = !self.current_queue(&edit.observed);
        let waiting = self.pending.is_some();
        let id = edit.field.entity_id();
        let empty = edit.field.read(cx).value().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .capture_action(cx.listener(|s, _: &Escape, w, cx| {
                cx.stop_propagation();
                s.finish_queue_edit(false, w, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(if stale { ui::WARNING } else { ui::MUTED })
                            .child(if stale {
                                "The queue changed. Copy your edit before closing."
                            } else {
                                "Edit queued message"
                            }),
                    )
                    .child(
                        button("remote-queue-dismiss", "Cancel")
                            .quiet()
                            .small()
                            .when(waiting, |b| b.off("Waiting for the server"))
                            .acts_on(id)
                            .on_click(cx.listener(|s, _, w, cx| s.finish_queue_edit(false, w, cx))),
                    )
                    .child(
                        button("remote-queue-apply", "Save")
                            .small()
                            .when(empty, |b| b.off("Write a message first"))
                            .when(stale, |b| b.off("Reopen this message in the current queue"))
                            .when(waiting, |b| b.off("Waiting for the server"))
                            .acts_on(id)
                            .on_click(cx.listener(|s, _, w, cx| s.finish_queue_edit(true, w, cx))),
                    ),
            )
            .child(
                Textarea::new(&edit.field)
                    .w_full()
                    .aria_label("Queued message")
                    .disabled(waiting),
            )
    }

    pub(super) fn queue_controls(&self, cx: &Context<Self>) -> Option<Div> {
        let summary = self.summary()?;
        let detail = self.detail.as_ref().filter(|d| d.id == summary.id)?;
        if let Some(edit) = &self.queue_edit {
            return Some(self.queue_editor(edit, cx));
        }
        let first = detail.queue.first()?;
        let observed = Arc::new(Observed {
            thread: Arc::new(summary.clone()),
            rows: detail.queue.clone(),
        });
        let movable = detail.can_reorder_queue();
        let mut list = div()
            .id("remote-queued")
            .flex()
            .flex_col()
            .gap(px(2.))
            .max_h(px(135.))
            .overflow_y_scroll()
            .role(Role::List)
            .aria_label("Queued messages");
        for (index, row) in detail.queue.iter().enumerate() {
            let control = |key: &str, label: &'static str, action: Action| {
                let seen = observed.clone();
                button(format!("remote-queue-{key}-{index}"), label)
                    .small()
                    .quiet()
                    .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                    .acts_on((row.as_ref().clone(), action))
                    .on_click(cx.listener(move |s, subject, w, cx| {
                        s.queue_action(seen.clone(), subject, w, cx)
                    }))
            };
            let preview = row
                .message
                .text
                .chars()
                .take(180)
                .collect::<String>()
                .replace(['\n', '\r'], " ");
            let files = row.message.attachments.len();
            let mut line = div()
                .flex()
                .items_center()
                .gap(px(3.))
                .flex_shrink_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(globe_core::readable::visible(&preview).into_owned()),
                )
                .when(files > 0, |l| {
                    l.child(div().text_color(ui::MUTED).child(if files == 1 {
                        "1 file".to_owned()
                    } else {
                        format!("{files} files")
                    }))
                });
            if movable
                && index == 0
                && !row.held
                && let Some(target) = detail.steering_target(summary, Steering::Live, files > 0)
            {
                line = line.child(
                    control("steer", "Steer", Action::Steer(target))
                        .tip("Send this message to the active turn"),
                );
            }
            if index == 0 && detail.can_start_queue(summary) {
                line = line.child(
                    control("resume", "Resume", Action::Start)
                        .tip("Send this prompt first and resume the queue"),
                );
            }
            if movable && index > 0 {
                line = line.child(
                    control(
                        "up",
                        "Move earlier",
                        Action::Move(Some(detail.queue[index - 1].id.clone())),
                    )
                    .icon(glyph::UP),
                );
            }
            if movable && index + 1 < detail.queue.len() {
                let before = detail.queue.get(index + 2).map(|next| next.id.clone());
                line = line
                    .child(control("down", "Move later", Action::Move(before)).icon(glyph::DOWN));
            }
            list = list.child(
                line.child(control("edit", "Edit queued message", Action::Edit).icon(glyph::EDIT))
                    .child(
                        control("cancel", "Remove queued message", Action::Cancel)
                            .icon(glyph::CLOSE),
                    ),
            );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .text_size(px(12.))
                .border_b_1()
                .border_color(ui::BORDER)
                .pb(px(5.))
                .child(div().text_color(ui::MUTED).child(if first.held {
                    "Queue paused"
                } else {
                    "Queued"
                }))
                .child(list),
        )
    }
}
