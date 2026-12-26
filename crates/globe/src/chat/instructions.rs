//! Asks once in each project whether its own `CLAUDE.md` or `AGENTS.md` may
//! instruct the agents there.
use super::Chat;
use crate::ui::{self, button};
use globe_engine::{
    accounts::Provider,
    thread::{Action, Done, Thread},
};
use gpui::{prelude::*, *};

/// The user's answer, which counts for the whole space.
pub(crate) struct Instruct(pub bool);
impl EventEmitter<Instruct> for Chat {}

impl Chat {
    /// Takes over the answer of the space.
    pub(crate) fn set_instructions(&mut self, answer: Option<bool>, cx: &mut Context<Self>) {
        if self.thread.desk(Action::SetInstructions(answer)) == Ok(Done::Yes) {
            self.hold();
            cx.notify();
        }
    }

    /// What the user has said, in words for a new thread.
    pub(super) fn instructions_note(&self) -> Option<String> {
        let names = self.folders.instructions.join(" and ");
        let answer = self.thread.read(Thread::instructions)?;
        (!names.is_empty()).then(|| match answer {
            true => format!("The agent follows this project’s {names}."),
            false => format!(
                "The agent doesn’t get this project’s {names}. You can change this in Edit space."
            ),
        })
    }

    pub(super) fn instructions_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let first = *self.folders.instructions.first()?;
        if self.thread.read(Thread::instructions).is_some() || self.thread.request_id().is_some() {
            return None;
        }
        let names = self.folders.instructions.join(" and ");
        let mut text = "They tell an agent how to work here. Say yes if you trust who wrote them. \
            Agents get only the text, so the project still can’t run commands by itself."
            .to_owned();
        if !self.unsent() {
            text += match self.thread.choice().provider {
                Provider::Claude => {
                    " The agent hasn’t had them so far. Your answer counts from the next message."
                }
                Provider::Codex => {
                    " The agent hasn’t had them so far. With Codex, your answer counts for new threads."
                }
            };
        } else {
            text += " Until you answer, it works without them.";
        }
        let answer = |id, label, answer: bool| {
            button(id, label)
                .small()
                .acts_on(names.clone())
                .on_click(cx.listener(move |chat, _: &String, window, cx| {
                    cx.emit(Instruct(answer));
                    chat.focus(window, cx);
                }))
        };
        Some(
            div()
                .debug_selector(|| "instructions-bar".into())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(6.))
                .px(px(14.))
                .py(px(12.))
                .rounded(px(12.))
                .border_1()
                .border_color(ui::BORDER)
                .text_size(ui::pt(13.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Follow this project’s instructions in {names}?")),
                )
                .child(div().text_color(ui::MUTED).child(text))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button("instructions-read", format!("Read {first}"))
                                .small()
                                .quiet()
                                .acts_on(first.to_owned())
                                .on_click(cx.listener(|chat, name: &String, window, cx| {
                                    chat.open_file(name.into(), None, window, cx);
                                })),
                        )
                        .child(answer("instructions-no", "Don’t follow", false))
                        .child(answer("instructions-yes", "Follow", true).main()),
                ),
        )
    }
}
