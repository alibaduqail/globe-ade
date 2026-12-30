//! Asks once in each project whether its own `CLAUDE.md` or `AGENTS.md` may
//! instruct the agents there.
use super::Chat;
use crate::ui::{self, button};
use globe_engine::{
    accounts::Provider,
    thread::{Action, Done, Thread},
};
use gpui::{prelude::*, *};
use std::rc::Rc;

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
        if self.thread.choice().provider == Provider::Acp {
            return Some("The ACP agent controls its own project instructions and access.".into());
        }
        let names = self.folders.instructions.join(" and ");
        let answer = self.thread.read(Thread::instructions)?;
        (!names.is_empty()).then(|| match answer {
            true => format!("The agent follows this project’s {names}."),
            false => format!(
                "The agent doesn’t get this project’s {names}. You can change this in Edit project."
            ),
        })
    }

    pub(super) fn instructions_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.thread.choice().provider == Provider::Acp {
            return None;
        }
        let first = *self.folders.instructions.first()?;
        if self.thread.read(Thread::instructions).is_some() || self.thread.request_id().is_some() {
            return None;
        }
        let note = match (self.unsent(), self.thread.choice().provider) {
            (true, _) => " Until you answer, it works without them.",
            (_, Provider::Claude) => " Your answer counts from the next message.",
            (_, Provider::Acp) => return None,
            (_, Provider::Codex) => " With Codex, your answer counts for new threads.",
        };
        let read = button("instructions-read", format!("Read {first}"))
            .small()
            .quiet()
            .acts_on(first.to_owned())
            .on_click(cx.listener(|chat, name: &String, window, cx| {
                chat.open_file(name.into(), None, window, cx);
            }));
        let answer = cx.listener(|chat, answer: &bool, window, cx| {
            cx.emit(Instruct(*answer));
            chat.focus(window, cx);
        });
        let read = Some(read.into_any_element());
        Some(question(&self.folders.instructions, note, read, answer))
    }
}

/// Asks whether agents may follow the project's `files`. `note` says from when.
pub(crate) fn question(
    files: &[&str],
    note: &str,
    read: Option<AnyElement>,
    answer: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Div {
    let names = files.join(" and ");
    let text = format!(
        "They tell an agent how to work here. Say yes if you trust who wrote them. \
         Agents get only the text, so the project still can’t run commands by itself.{note}"
    );
    let answer = Rc::new(answer);
    let choice = |id, label, yes: bool| {
        let answer = answer.clone();
        button(id, label)
            .small()
            .acts_on(names.clone())
            .on_click(move |_: &String, window, cx| answer(&yes, window, cx))
    };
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
                .children(read)
                .child(choice("instructions-no", "Don’t follow", false))
                .child(choice("instructions-yes", "Follow", true).main()),
        )
}
