//! Prompts on their way out and back: one that the agent doesn't have yet, one
//! that got no answer, and earlier ones to change and send again.
use super::{Chat, Page};
use crate::{
    press::Serial,
    ui::{self, button},
};
use globe_core::session::{ItemContent, Outcome, Turn, TurnState};
use globe_engine::thread::{Action, Refusal, Thread, unsent};
use gpui::{prelude::*, *};
use gpui_component::input::{MoveDown, MoveUp};
use std::time::Duration;

/// A prompt that goes out sooner than this moves straight to the transcript.
const SOON: Duration = Duration::from_millis(250);

/// A prompt between the composer and the agent. A new worktree can take a while.
pub(super) struct Outgoing {
    pub text: String,
    late: bool,
    /// The prompt that was on its way when this one was sent, until it is known
    /// that this one waits in the queue.
    pub before: Option<Box<Outgoing>>,
    _timer: Task<()>,
}

impl Outgoing {
    pub fn new(text: String, before: Option<Self>, cx: &mut Context<Chat>) -> Self {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SOON).await;
            let _ = this.update(cx, |chat, cx| {
                if let Some(outgoing) = &mut chat.outgoing {
                    outgoing.late = true;
                    cx.notify();
                }
            });
        });
        Self {
            text,
            late: false,
            before: before.map(Box::new),
            _timer: timer,
        }
    }
}

/// Whether the reply has nothing in it that the user could have seen.
fn silent(turn: &Turn) -> bool {
    let mut items = turn.items.iter();
    items.all(|item| match &item.content {
        ItemContent::Text(text) => text.trim().is_empty(),
        ItemContent::Thinking(_) => true,
        ItemContent::ToolCall(_) => false,
    })
}

/// The last turn, if the user may want it again.
fn unfinished(thread: &Thread) -> Option<&Turn> {
    let turn = thread.record().session.turns().last()?;
    let bad = match &turn.state {
        TurnState::Finished(outcome) => *outcome != Outcome::Completed,
        _ => false,
    };
    (bad && turn.prompt.is_some()).then_some(turn)
}

impl Chat {
    /// Puts words in the composer, with the caret at their end.
    fn set_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.track_reply(cx);
        self.mentions = Default::default();
        self.draft(window, cx).update(cx, |field, cx| {
            let end = text.len();
            field.set_value(text, window, cx);
            field.set_selected_range(end..end, cx);
        });
        // That emits no change event.
        self.keep_draft(cx);
        cx.notify();
    }

    /// Puts a prompt back in the composer, before anything typed since.
    fn give_back(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.draft_value(cx);
        if !typed.starts_with(prompt) {
            self.set_draft(unsent(prompt, &typed), window, cx);
        }
    }

    /// Nothing is under way any more. A prompt that never reached the agent
    /// comes back, and so does one whose reply was stopped before it began.
    pub(super) fn take_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stopped = self.stopped.take();
        if let Some(outgoing) = self.outgoing.take() {
            return self.give_back(&outgoing.text, window, cx);
        }
        let over = self.finished_turns().0;
        if stopped.is_none_or(|before| before + 1 != over) {
            return;
        }
        let prompt = self.thread.read(|thread| {
            let turn = unfinished(thread).filter(|turn| silent(turn))?;
            turn.prompt.clone()
        });
        if let Some(prompt) = prompt {
            self.give_back(&prompt, window, cx);
        }
    }

    /// The prompt that is on its way, once that takes long enough to wonder.
    pub(super) fn outgoing_view(&self) -> Option<Div> {
        let outgoing = self.outgoing.as_ref().filter(|outgoing| outgoing.late)?;
        let step = self.thread.preparing().unwrap_or("Sending");
        Some(
            div()
                .debug_selector(|| "outgoing".into())
                .w_full()
                .max_w(px(crate::live::COLUMN))
                .mx_auto()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(6.))
                .child(
                    div()
                        .max_w(relative(0.9))
                        .px(px(18.))
                        .py(px(12.))
                        .rounded(px(17.))
                        .rounded_br(px(5.))
                        .bg(ui::BUBBLE)
                        .text_size(px(15.))
                        .line_height(px(24.))
                        .text_color(ui::STRONG)
                        .child(div().line_clamp(8).child(outgoing.text.clone())),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(ui::MUTED)
                        .child(format!("{}…", step.trim_end_matches('…'))),
                ),
        )
    }

    /// Offers the last prompt again when its reply failed, was stopped or was
    /// cut off, unless its words are in the composer already.
    pub(super) fn again_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (prompt, kept) = self.thread.read(|thread| {
            if thread.busy() || thread.session_lost() {
                return None;
            }
            let turn = unfinished(thread)?;
            Some((turn.prompt.clone()?, !silent(turn)))
        })?;
        if self.draft_value(cx).starts_with(&prompt) {
            return None;
        }
        // The next prompt goes to the same conversation, in the same folder.
        let says = match kept {
            true => "The agent remembers this reply, and what it changed stays.",
            false => "Send the same message again, or change it first.",
        };
        let turn = self.finished_turns();
        Some(
            div()
                .debug_selector(|| "again-bar".into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .text_size(px(12.))
                .text_color(ui::MUTED)
                .child(div().min_w_0().flex_1().child(says))
                .child(
                    button("try-again", "Try again")
                        .small()
                        .tip("Send the same message again")
                        .acts_on(turn)
                        .on_click(cx.listener(|this, &turn, w, cx| this.try_again(turn, w, cx))),
                )
                .child(
                    button("edit-again", "Edit message")
                        .small()
                        .tip("Put the message back in the composer")
                        .acts_on(turn)
                        .on_click(cx.listener(|this, &turn, w, cx| {
                            if let Some(prompt) = this.failed_prompt(turn) {
                                this.give_back(&prompt, w, cx);
                                this.focus_draft(w, cx);
                            }
                        })),
                ),
        )
    }

    /// The prompt that the buttons were drawn for, if its turn is still the last.
    fn failed_prompt(&self, turn: Serial) -> Option<String> {
        let last = self.finished_turns() == turn;
        let read = |thread: &Thread| unfinished(thread)?.prompt.clone();
        last.then(|| self.thread.read(read)).flatten()
    }

    /// Sends the last prompt again. What is in the composer stays there.
    fn try_again(&mut self, turn: Serial, window: &mut Window, cx: &mut Context<Self>) {
        self.hold();
        self.hear(window, cx);
        let Some(prompt) = self.failed_prompt(turn) else {
            return;
        };
        self.expect_same_models(cx);
        match self.thread.desk(Action::Submit(prompt.clone())) {
            Ok(_) => self.outgoing = Some(Outgoing::new(prompt, None, cx)),
            Err(Refusal::Failed(_)) => cx.notify(),
            Err(_) => {}
        }
        self.hear(window, cx);
        self.keep_draft(cx);
    }

    /// Up in an empty composer brings back the last prompt, and again the one
    /// before it. Down goes the other way. They move the caret as usual once
    /// the words were changed, or while there is a line to move to.
    pub(super) fn with_recall(&self, root: Div, cx: &mut Context<Self>) -> Div {
        if self.mentions.listed() {
            return root;
        }
        root.capture_action(cx.listener(|this, _: &MoveUp, w, cx| this.recall(true, w, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, w, cx| this.recall(false, w, cx)))
    }

    fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.draft(window, cx);
        // A message in the queue has a field of its own.
        if !field.focus_handle(cx).is_focused(window)
            || !matches!(self.page, Page::Chat)
            || self.asked.is_some()
        {
            return;
        }
        let (text, caret) = field.read_with(cx, |field, _| (field.value(), field.cursor()));
        let prompts: Vec<(usize, String)> = self.thread.read(|thread| {
            let turns = thread.record().session.turns().iter().enumerate();
            turns
                .filter_map(|(i, turn)| Some((i, turn.prompt.clone()?)))
                .collect()
        });
        let at = self.recalled.and_then(|turn| {
            let same = |(i, prompt): &(usize, String)| *i == turn && *prompt == text.as_ref();
            prompts.iter().position(same)
        });
        let next = match (at, older) {
            (None, true) if text.is_empty() => prompts.len().checked_sub(1),
            (Some(at), true) if !text[..caret].contains('\n') => at.checked_sub(1),
            (Some(at), false) if !text[caret..].contains('\n') => Some(at + 1),
            _ => return,
        };
        cx.stop_propagation();
        let Some(next) = next else { return };
        let found = prompts.into_iter().nth(next);
        self.recalled = found.as_ref().map(|(turn, _)| *turn);
        let text = found.map(|(_, prompt)| prompt).unwrap_or_default();
        self.set_draft(text, window, cx);
    }
}
