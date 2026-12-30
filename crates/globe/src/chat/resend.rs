//! Prompts on their way out and back: one that the agent doesn't have yet, one
//! that got no answer, and earlier ones to change and send again.
use super::{Chat, Page, again::BranchOff};
use crate::{
    pictures,
    press::Serial,
    ui::{self, button},
};
use globe_core::session::{ItemContent, Outcome, Turn, TurnState};
use globe_engine::thread::{Action, Message, Refusal, Thread};
use gpui::{prelude::*, *};
use gpui_component::input::{MoveDown, MoveUp};
use std::time::Duration;

/// A prompt that goes out sooner than this moves straight to the transcript.
const SOON: Duration = Duration::from_millis(250);

/// A prompt between the composer and the agent. A new worktree can take a while.
pub(super) struct Outgoing {
    pub prompt: Message,
    /// The host may have cleared the pin by the time the window hears of the move.
    pub comparison: bool,
    late: bool,
    /// The prompt that was on its way when this one was sent, until it is known
    /// that this one waits in the queue.
    pub before: Option<Box<Outgoing>>,
    _timer: Task<()>,
}

impl Outgoing {
    pub fn new(
        prompt: Message,
        before: Option<Self>,
        comparison: bool,
        cx: &mut Context<Chat>,
    ) -> Self {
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
            prompt,
            comparison,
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

/// The prompt of a turn, with its pictures.
pub(super) fn prompt(turn: &Turn) -> Option<Message> {
    Some(Message {
        text: turn.prompt.clone()?,
        pictures: turn.pictures.clone(),
    })
}

/// The last turn, if the user may want it again.
fn unfinished(thread: &Thread) -> Option<&Turn> {
    // What failed in the thread that this one was begun from is nothing to try again.
    if thread.record().only_inherited() {
        return None;
    }
    let turn = thread.record().session.turns().last()?;
    let bad = match &turn.state {
        TurnState::Finished(outcome) => *outcome != Outcome::Completed,
        _ => false,
    };
    (bad && turn.prompt.is_some()).then_some(turn)
}

impl Chat {
    /// Puts a message in the composer, with the caret at its end.
    pub(super) fn set_draft(
        &mut self,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.track_reply(cx);
        self.mentions = Default::default();
        let Message { text, pictures } = message;
        self.draft(window, cx).update(cx, |field, cx| {
            let end = text.len();
            field.set_value(text, window, cx);
            field.set_selected_range(end..end, cx);
        });
        self.pictures.list = pictures;
        // That emits no change event.
        self.keep_draft(cx);
        cx.notify();
    }

    /// Puts a prompt back in the composer, before anything typed since.
    pub(super) fn give_back(
        &mut self,
        mut prompt: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut draft = self.draft_message(cx);
        draft.pictures.retain(|p| !prompt.pictures.contains(p));
        if draft.text.starts_with(&prompt.text) {
            prompt.text.clear();
        }
        self.set_draft(prompt.then(draft), window, cx);
    }

    /// Nothing is under way any more. A prompt that never reached the agent
    /// comes back, and so does one whose reply was stopped before it began.
    pub(super) fn take_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stopped = self.stopped.take();
        if let Some(outgoing) = self.outgoing.take() {
            return self.give_back(outgoing.prompt, window, cx);
        }
        let over = self.finished_turns().0;
        if stopped.is_none_or(|before| before + 1 != over) {
            return;
        }
        let silent = |thread: &Thread| prompt(unfinished(thread).filter(|turn| silent(turn))?);
        if let Some(prompt) = self.thread.read(silent) {
            self.give_back(prompt, window, cx);
        }
    }

    /// The prompt that is on its way, once that takes long enough to wonder.
    pub(super) fn outgoing_view(&self) -> Option<Div> {
        let outgoing = self.outgoing.as_ref().filter(|outgoing| outgoing.late)?;
        let step = self.thread.preparing().unwrap_or("Sending");
        let Message { text, pictures } = &outgoing.prompt;
        let folder = self.thread.read(Thread::pictures_folder);
        let shows = !pictures.is_empty();
        let says = !(shows && text.trim().is_empty());
        Some(
            div()
                .debug_selector(|| "outgoing".into())
                .w_full()
                .max_w(ui::pt(crate::live::COLUMN))
                .mx_auto()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(6.))
                .when(shows, |view| {
                    view.child(pictures::shown(pictures, &folder.unwrap_or_default()))
                })
                .when(says, |view| {
                    view.child(
                        div()
                            .max_w(relative(0.9))
                            .px(px(18.))
                            .py(px(12.))
                            .rounded(px(17.))
                            .rounded_br(px(5.))
                            .bg(ui::BUBBLE)
                            .text_size(ui::pt(15.))
                            .line_height(ui::pt(24.))
                            .text_color(ui::STRONG)
                            .child(div().line_clamp(8).child(text.clone())),
                    )
                })
                .child(
                    div()
                        .text_size(ui::pt(12.))
                        .text_color(ui::MUTED)
                        .child(format!("{}…", step.trim_end_matches('…'))),
                ),
        )
    }

    /// Whether the last prompt is offered again because its reply failed, was stopped
    /// or was cut off, and then whether the agent did anything. Its words may be in
    /// the composer already.
    pub(super) fn offers_again(&self, cx: &App) -> Option<bool> {
        let (last, kept) = self.thread.read(|thread| {
            if thread.busy() || thread.session_lost() {
                return None;
            }
            let turn = unfinished(thread)?;
            let last = prompt(turn)?;
            (!thread.tries_again()).then_some((last, !silent(turn)))
        })?;
        let draft = self.draft_message(cx);
        let shown = |picture| draft.pictures.contains(picture);
        if draft.text.starts_with(&last.text)
            && (!last.text.is_empty() || last.pictures.iter().all(shown))
        {
            return None;
        }
        Some(kept)
    }

    pub(super) fn again_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let kept = self.offers_again(cx)?;
        // Trying again undoes nothing: it goes on in the same folder and session.
        let later = self.later_button(true, cx);
        let says = match kept {
            _ if later.is_some() => "Sent now, it would meet the same limit.",
            true => "What the agent already did stays as it is.",
            false => "Send the same message again, or change it first.",
        };
        let turn = self.finished_turns();
        let last = self.last_prompt();
        Some(
            div()
                .debug_selector(|| "again-bar".into())
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .text_size(ui::pt(12.))
                .text_color(ui::MUTED)
                .child(
                    ui::said("again-says", Role::Label, says)
                        .min_w(ui::pt(200.))
                        .flex_1()
                        .child(says),
                )
                .children(later.map(ui::Button::main))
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
                                this.give_back(prompt, w, cx);
                                this.focus_draft(w, cx);
                            }
                        })),
                )
                .children(last.map(|last| {
                    button("branch-again", "Start over in a new thread")
                        .small()
                        .tip("With your files as they were before this message. This thread stays as it is")
                        .acts_on(Serial(last))
                        .on_click(cx.listener(|_, &Serial(turn), _, cx| {
                            cx.emit(BranchOff::Before(turn));
                        }))
                })),
        )
    }

    /// See [`BranchOff`].
    pub(crate) fn start_over(&self, cx: &mut Context<Self>) {
        if let Some(turn) = self.last_prompt() {
            cx.emit(BranchOff::Before(turn));
        }
    }

    /// The turn of the last prompt, if a new thread can begin there with files of its own.
    pub(crate) fn last_prompt(&self) -> Option<usize> {
        self.thread
            .read(|thread| {
                let last = thread.record().session.turns().len().checked_sub(1)?;
                let copy = thread.record().worktree().is_some();
                (copy && thread.can_branch_off(last).is_ok()).then_some(last)
            })
            .filter(|_| !self.branching)
    }

    /// The prompt that the buttons were drawn for, if its turn is still the last.
    fn failed_prompt(&self, turn: Serial) -> Option<Message> {
        let last = self.finished_turns() == turn;
        let read = |thread: &Thread| prompt(unfinished(thread)?);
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
            Ok(_) => self.outgoing = Some(Outgoing::new(prompt, None, false, cx)),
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
        let caret = field.read(cx).cursor();
        let draft = self.draft_message(cx);
        let text = &draft.text;
        let prompts: Vec<(usize, Message)> = self.thread.read(|thread| {
            let turns = thread.record().session.turns().iter().enumerate();
            turns
                .filter_map(|(i, turn)| Some((i, prompt(turn)?)))
                .collect()
        });
        let at = self.recalled.and_then(|turn| {
            let same = |(i, prompt): &(usize, Message)| *i == turn && *prompt == draft;
            prompts.iter().position(same)
        });
        let next = match (at, older) {
            (None, true) if text.is_empty() && draft.pictures.is_empty() => {
                prompts.len().checked_sub(1)
            }
            (Some(at), true) if !text[..caret].contains('\n') => at.checked_sub(1),
            (Some(at), false) if !text[caret..].contains('\n') => Some(at + 1),
            _ => return,
        };
        cx.stop_propagation();
        let Some(next) = next else { return };
        let found = prompts.into_iter().nth(next);
        self.recalled = found.as_ref().map(|(turn, _)| *turn);
        let prompt = found.map(|(_, prompt)| prompt).unwrap_or_default();
        self.set_draft(prompt, window, cx);
    }
}
