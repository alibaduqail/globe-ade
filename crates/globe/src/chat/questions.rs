//! The choices of a question from the agent. The mouse picks one, and so do the
//! number keys, or the arrows and Space, while the composer is empty.
use super::{Chat, request_card::Body};
use crate::{glyph, press::Press, ui};
use globe_core::{
    readable::visible,
    session::{Question, RequestId},
};
use gpui::{prelude::*, *};
use gpui_component::input::{MoveDown, MoveUp};
use std::rc::Rc;

/// Where the keyboard is among the choices.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct At {
    /// The question that the number keys answer.
    question: usize,
    /// The choice that Space picks, once an arrow has gone to one.
    choice: Option<usize>,
}

impl At {
    /// The choice below this one, or above it, in the same question or the next.
    fn moved(self, down: bool, questions: &[Question]) -> Self {
        let all = questions.iter().enumerate().flat_map(|(question, q)| {
            (0..q.options.len()).map(move |i| Self {
                question,
                choice: Some(i),
            })
        });
        let all: Vec<Self> = all.collect();
        let here = all.iter().position(|at| *at == self);
        let next = match (here, down) {
            (Some(i), true) => i + 1,
            (Some(i), false) => i.saturating_sub(1),
            // The first press goes to the question at hand.
            (None, _) => all
                .iter()
                .position(|at| at.question == self.question)
                .unwrap_or(0),
        };
        all.get(next).copied().unwrap_or(self)
    }
}

impl Chat {
    fn open_questions(&self) -> Option<(RequestId, Rc<[Question]>, ScrollHandle)> {
        let card = self.card.as_ref()?;
        match &card.body {
            Body::Question { questions, scroll } => {
                Some((card.request.clone(), questions.clone(), scroll.clone()))
            }
            Body::Permission { .. } => None,
        }
    }

    /// Picks a choice, or takes it back.
    fn choose(&mut self, request: &RequestId, i: usize, j: usize, cx: &mut Context<Self>) {
        let Some((open, questions, _)) = self.open_questions() else {
            return;
        };
        if open != *request || self.thread.request_id().as_ref() != Some(request) {
            return;
        }
        let Some((question, option)) = questions.get(i).and_then(|q| Some((q, q.options.get(j)?)))
        else {
            return;
        };
        let count = self.choices.len().max(questions.len());
        self.choices.resize_with(count, Vec::new);
        let set = &mut self.choices[i];
        let had = set.contains(&option.label);
        if !question.multi_select {
            set.clear();
        }
        if had {
            set.retain(|label| *label != option.label);
        } else {
            set.push(option.label.clone());
        }
        self.at.question = i;
        // One choice is all it takes, so the keys go on to the next question.
        if !had && !question.multi_select && i + 1 < questions.len() {
            self.at = At {
                question: i + 1,
                choice: None,
            };
        }
        cx.notify();
    }

    /// Whether the choice that the arrows went to is chosen already.
    fn marked_is_chosen(&self) -> bool {
        let marked = || {
            let (_, questions, _) = self.open_questions()?;
            let question = questions.get(self.at.question)?;
            let option = question.options.get(self.at.choice?)?;
            let chosen = self.choices.get(self.at.question)?;
            Some(chosen.contains(&option.label))
        };
        marked().unwrap_or_default()
    }

    /// The question that takes the keys, if one does now.
    fn asks_keys(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(RequestId, Rc<[Question]>, ScrollHandle)> {
        let open = self.open_questions().filter(|_| self.may_ask(window, cx))?;
        self.settled(&open.0, cx).then_some(open)
    }

    /// Whether the keys that choose belong to an open question. With text in the
    /// composer they write.
    fn may_ask(&self, window: &Window, cx: &App) -> bool {
        let composing = self.draft_field();
        let composing = composing.is_some_and(|draft| draft.focus_handle(cx).is_focused(window));
        composing && self.draft_value(cx).is_empty() && self.picker.is_none()
    }

    /// Hears the keys that choose, before the composer does.
    pub(super) fn choice_keys(root: Div, cx: &mut Context<Self>) -> Div {
        root.capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            let key = &event.keystroke;
            if key.modifiers.modified() || event.is_held {
                return;
            }
            let digit = key.key.parse::<usize>().ok().filter(|n| *n > 0);
            let marks = this.at.choice.is_some() && !this.marked_is_chosen();
            if digit.is_none() && key.key != "space" && !(key.key == "enter" && marks) {
                return;
            }
            let Some((request, _, _)) = this.asks_keys(window, cx) else {
                // Too early to count. Typed into the composer, it would turn the
                // next Enter into a refusal.
                if this.open_questions().is_some() && this.may_ask(window, cx) {
                    cx.stop_propagation();
                }
                return;
            };
            let choice = match digit {
                Some(n) => Some(n - 1),
                None => this.at.choice,
            };
            if let Some(choice) = choice {
                this.choose(&request, this.at.question, choice, cx);
            }
            cx.stop_propagation();
        }))
        .capture_action(cx.listener(|this, _: &MoveUp, w, cx| this.move_choice(false, w, cx)))
        .capture_action(cx.listener(|this, _: &MoveDown, w, cx| this.move_choice(true, w, cx)))
    }

    fn move_choice(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, questions, scroll)) = self.asks_keys(window, cx) else {
            return;
        };
        cx.stop_propagation();
        self.at = self.at.moved(down, &questions);
        let above: usize = questions[..self.at.question]
            .iter()
            .map(|q| q.options.len() + 1)
            .sum();
        scroll.scroll_to_item(above + 1 + self.at.choice.unwrap_or(0));
        cx.notify();
    }

    pub(super) fn questions(
        &self,
        request: &RequestId,
        questions: &[Question],
        scroll: &ScrollHandle,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut content = div()
            .id("content")
            .debug_selector(|| "request-text".into())
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .flex()
            .flex_col()
            .gap(px(6.));
        for (i, q) in questions.iter().enumerate() {
            let text = SharedString::from(visible(&q.text).into_owned());
            content = content.child(
                div()
                    .id(("question", i))
                    .role(Role::Label)
                    .aria_value(text.clone())
                    .flex_shrink_0()
                    .when(i > 0, |s| s.pt(px(6.)))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::STRONG)
                    .child(text),
            );
            for j in 0..q.options.len() {
                content = content.child(self.choice(request, q, i, j, cx));
            }
        }
        content
    }

    fn choice(
        &self,
        request: &RequestId,
        q: &Question,
        i: usize,
        j: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let option = &q.options[j];
        let label = SharedString::from(visible(&option.label).into_owned());
        let detail = option.description.as_deref();
        let detail = detail.map(|d| SharedString::from(visible(d).into_owned()));
        let set = self.choices.get(i);
        let selected = set.is_some_and(|set| set.contains(&option.label));
        let here = self.at.question == i;
        let marked = here && self.at.choice == Some(j);
        let (role, marks) = match q.multi_select {
            true => (Role::CheckBox, [glyph::BOX, glyph::BOX_CHOSEN]),
            false => (Role::RadioButton, [glyph::ONE, glyph::ONE_CHOSEN]),
        };
        div()
            .id(SharedString::from(format!("choice-{i}-{j}")))
            .debug_selector(move || format!("choice-{i}-{j}"))
            .role(role)
            .aria_label(label.clone())
            .when_some(detail.clone(), |s, detail| s.aria_description(detail))
            .aria_toggled(selected.into())
            .flex_shrink_0()
            .flex()
            .gap(px(8.))
            .cursor_pointer()
            .rounded(px(6.))
            .px(px(9.))
            .py(px(6.))
            .border_1()
            .border_color(if marked { ui::ACCENT } else { ui::NONE })
            .bg(if selected { ui::SELECTED } else { ui::HOVER })
            .hover(|s| s.bg(ui::SELECTED))
            // The composer keeps the focus, so that typing goes on.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .child(
                marks[usize::from(selected)]
                    .draw(ui::pt(16.), if selected { ui::STRONG } else { ui::MUTED })
                    // In the middle of the first line.
                    .mt(ui::pt(2.)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(label)
                    .children(detail.map(|d| div().text_color(ui::MUTED).child(d))),
            )
            .when(here && j < 9 && !self.behind, |s| {
                s.child(
                    div()
                        .debug_selector(move || format!("choice-key-{j}"))
                        .flex_shrink_0()
                        .text_color(ui::FAINT)
                        .child((j + 1).to_string()),
                )
            })
            .acts_on(request.clone())
            .on_click(cx.listener(move |this, id, _, cx| this.choose(id, i, j, cx)))
    }
}
