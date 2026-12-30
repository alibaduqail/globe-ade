use super::Chat;
use crate::{
    models::Catalog,
    shell::suggestions,
    ui::{self, button},
};
use globe_core::goals::{Command, Goal, Status, Support};
use globe_engine::thread::Action;
use gpui::{prelude::*, *};
use gpui_component::input::{Escape, IndentInline, MoveRight};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Hints {
    dismissed: Option<usize>,
    shown: Option<String>,
    observing: Option<Subscription>,
}

impl Chat {
    pub(super) fn goal_draft(&self, cx: &App) -> bool {
        Command::parse(&self.draft_value(cx), !self.pictures.list.is_empty()).is_some()
    }

    fn candidate(&self, cx: &App) -> Option<(usize, String)> {
        if !suggestions::enabled(cx)
            || !self.draft_value(cx).is_empty()
            || self.pictures.adding()
            || !self.pictures.list.is_empty()
            || self.asked.is_some()
            || self.rewriting.is_some()
            || self.picker.is_some()
            || self.bringing()
            || !self.run_models.is_empty()
            || self.mentions.visible
        {
            return None;
        }
        self.thread.read(|thread| {
            let turn = thread.record().session.turns().len();
            if self.hints.dismissed == Some(turn) {
                return None;
            }
            Some((turn, thread.suggestion()?.to_owned()))
        })
    }

    fn finish_suggestion(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((turn, text)) = self.candidate(cx) else {
            return;
        };
        if self.hints.shown.as_ref() != Some(&text) {
            return;
        }
        self.hints.dismissed = Some(turn);
        if accept {
            self.draft(window, cx).update(cx, |draft, cx| {
                let end = text.len();
                draft.set_value(text, window, cx);
                draft.set_selected_range(end..end, cx);
            });
            self.keep_draft(cx);
            self.focus_draft(window, cx);
        }
        cx.notify();
    }

    pub(super) fn with_goals(
        &mut self,
        mut root: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.hints.observing.is_none() {
            self.hints.observing =
                Some(cx.observe_global::<suggestions::Preference>(|_, cx| cx.notify()));
        }
        if let Some((support, goal)) = self.thread.read(|thread| {
            let goal = thread.goal()?;
            let support = thread.goal_support(cx.global::<Catalog>())?;
            Some((support, goal.clone()))
        }) {
            root = root.child(self.goal_row(support, goal, cx));
        }
        let offered = self.candidate(cx).map(|(_, text)| text);
        if offered != self.hints.shown {
            let hint = offered
                .clone()
                .unwrap_or_else(|| self.placeholder().to_owned());
            self.draft(window, cx)
                .update(cx, |draft, cx| draft.set_placeholder(hint, window, cx));
            self.hints.shown.clone_from(&offered);
        }
        let Some(text) = offered else {
            return root;
        };
        root.capture_action(cx.listener(|this, _: &IndentInline, w, cx| {
            cx.stop_propagation();
            this.finish_suggestion(true, w, cx);
        }))
        .capture_action(cx.listener(|this, _: &MoveRight, w, cx| {
            cx.stop_propagation();
            this.finish_suggestion(true, w, cx);
        }))
        .capture_action(cx.listener(|this, _: &Escape, w, cx| {
            cx.stop_propagation();
            this.finish_suggestion(false, w, cx);
        }))
        .child(
            div()
                .debug_selector(|| "prompt-suggestion".into())
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    button("accept-suggestion", "Insert suggestion  ⇥")
                        .small()
                        .quiet()
                        .tip("Press Tab or Right Arrow to edit this suggestion")
                        .acts_on(text.clone())
                        .on_click(
                            cx.listener(|this, _, w, cx| this.finish_suggestion(true, w, cx)),
                        ),
                )
                .child(
                    button("dismiss-suggestion", "Dismiss  Esc")
                        .small()
                        .quiet()
                        .acts_on(text)
                        .on_click(
                            cx.listener(|this, _, w, cx| this.finish_suggestion(false, w, cx)),
                        ),
                ),
        )
    }

    fn goal_row(&self, support: Support, goal: Goal, cx: &mut Context<Self>) -> Div {
        let objective = SharedString::from(goal.objective);
        let mut detail: String = objective.chars().take(320).collect();
        if detail.len() < objective.len() {
            detail.push('…');
        }
        if let Some(used) = goal.tokens_used {
            match goal.token_budget {
                Some(limit) => detail.push_str(&format!("\n{used} of {limit} tokens")),
                None => detail.push_str(&format!("\n{used} tokens")),
            }
        }
        if let Some(seconds) = goal.time_used_seconds {
            detail.push_str(&format!("\n{}m {}s elapsed", seconds / 60, seconds % 60));
        }
        if let Some(check) = &goal.last_check {
            detail.push_str("\nLast check — ");
            detail.extend(check.chars().take(200));
        }
        let mut label = format!("Goal {}", goal.status.label());
        if let Some(checks) = goal.checks.filter(|n| *n > 0) {
            label.push_str(&format!(
                " · {checks} {}",
                if checks == 1 { "check" } else { "checks" }
            ));
        }
        let action = |id: &'static str, name: &'static str, command: &'static str| {
            button(id, name)
                .small()
                .quiet()
                .when(
                    self.picker.is_some() || self.bringing() || self.thread.stopping(),
                    |b| b.off("Wait for the agent to settle."),
                )
                .acts_on((objective.clone(), goal.status.label()))
                .on_click(cx.listener(
                    move |this, (objective, status): &(SharedString, &'static str), window, cx| {
                        if this.hold()
                            || !this.thread.read(|thread| {
                                thread.goal().is_some_and(|g| {
                                    g.objective.as_str() == objective.as_ref()
                                        && g.status.label() == *status
                                })
                            })
                        {
                            return;
                        }
                        let _ = this.thread.desk_if_heard(Action::Submit(command.into()));
                        this.hear(window, cx);
                        cx.notify();
                    },
                ))
        };
        let can_pause = support != Support::Claude;
        let mut row = div()
            .debug_selector(|| "thread-goal".into())
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(7.))
            .text_size(ui::pt(12.))
            .child(div().text_color(ui::MUTED).child(label))
            .child(
                div()
                    .id("goal-objective")
                    .debug_selector(|| "goal-objective".into())
                    .tooltip(ui::Tip::view(detail))
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(ui::TEXT)
                    .child(objective.clone()),
            );
        if can_pause && goal.status == Status::Active {
            row = row.child(action("pause-goal", "Pause", "/goal pause"));
        } else if can_pause && goal.status != Status::Complete {
            row = row.child(action("resume-goal", "Resume", "/goal resume"));
        }
        row.child(action("clear-goal", "Clear", "/goal clear"))
    }
}
