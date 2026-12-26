//! What the user has let the agent do without asking until its process ends,
//! on screen. The engine keeps it with the running agent. This draws it and
//! offers to give it.

use super::{Chat, request_card::session_name, requests::Verdict};
use crate::{
    press::Fixed,
    ui::{self, Button, button},
};
use globe_core::{
    readable::{self, Tone},
    session::{Grant, RequestId},
};
use globe_engine::thread::{Action, Thread};
use gpui::{prelude::*, *};

/// One grant in words, with the command, path or host it applies to.
pub(super) fn line(words: &SharedString, value: Option<&SharedString>, cx: &App) -> Div {
    // A short value fits beside its words. A long one goes under them.
    let beside =
        value.is_some_and(|value| !value.contains('\n') && words.len() + value.len() <= 60);
    let value = value.map(|value| {
        div()
            .min_w_0()
            .when(!beside, |el| el.pl(px(10.)))
            .font_family(ui::code(cx))
            .text_size(ui::pt(12.))
            .child(value.clone())
    });
    div()
        .flex()
        .flex_shrink_0()
        .map(|el| match beside {
            true => el.items_baseline().gap(px(8.)),
            false => el.flex_col(),
        })
        .child(div().text_color(ui::MUTED).child(words.clone()))
        .children(value)
}

fn lines(grants: &[Grant], cx: &App) -> impl Iterator<Item = Div> {
    readable::grants(grants, &[])
        .into_iter()
        .map(|(words, value)| {
            let value = value.map(|value| readable::unmistakable(&value, Tone::Field).into());
            line(&words.into(), value.as_ref(), cx)
        })
}

/// All of it in a few words. The list says exactly what.
fn allowed(grants: &[Grant]) -> &'static str {
    let edits = grants.iter().any(|grant| matches!(grant, Grant::Edits));
    match (edits, grants.len()) {
        (true, 1) => "Edits are allowed",
        (true, _) => "Edits and some commands are allowed",
        (false, _) => "Some steps are allowed",
    }
}

impl Chat {
    /// It waits until the end of the card has been in view, because what it
    /// covers is written there.
    pub(super) fn session_button(
        &self,
        request: &RequestId,
        partly: bool,
        plan: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let provider = self.thread.read(Thread::active_provider).name();
        let hint = format!(
            "{provider} forgets this when it restarts, as when you settle the thread, \
             change its model, effort or permissions, or quit Globe"
        );
        button("allow-session", session_name(plan))
            .map(|allow| match partly {
                true => allow.off("Read to the end first. What it covers is written there"),
                false => allow.tip(hint),
            })
            .acts_on(request.clone())
            .on_click(cx.listener(|this, id, w, cx| this.press_answer(id, Verdict::Session, w, cx)))
    }

    /// Ends the agent, so that the next message starts one that asks again.
    fn ask_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It refuses while a reply runs, which the dimmed button shows.
        let _ = self.thread.desk(Action::AskAgain);
        self.hear(window, cx);
    }

    /// A reminder that anything is allowed.
    pub(super) fn allowed_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let (grants, asking, has_grants) = self.thread.read(|thread| {
            let asking = thread.request_id().is_some();
            (
                thread.allowed().to_vec(),
                asking,
                thread.has_session_grants(),
            )
        });
        // A request card needs the room more, so this waits until it is answered.
        if !has_grants || asking {
            return None;
        }
        let provider = self.thread.read(Thread::active_provider).name();
        if self.computer.is_some() {
            return Some(
                div()
                    .debug_selector(|| "allowed".into())
                    .text_size(ui::pt(13.))
                    .text_color(ui::MUTED)
                    .child(format!("Allowed until {provider} restarts")),
            );
        }
        let working = self.thread.busy();
        let hint =
            format!("Restarts {provider} for your next message. Anything it left running stops");
        let open = self.shows_allowed;
        let content = open.then(|| {
            let content = div()
                .id("grants")
                .min_h_0()
                .max_h(window.viewport_size().height * 0.12)
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(lines(&grants, cx));
            crate::readable::with_more_below("allowed-list".into(), content, window, cx)
        });
        let show = if open { "Hide" } else { "Show" };
        Some(
            div()
                .debug_selector(|| "allowed".into())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(4.))
                .px(px(13.))
                .py(px(5.))
                .rounded(px(12.))
                .border_1()
                .border_color(ui::BORDER)
                .text_size(ui::pt(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("{} until {provider} restarts", allowed(&grants))),
                        )
                        .child(
                            button("allowed-show", show)
                                .small()
                                .quiet()
                                .name(format!("{show} what is allowed"))
                                .acts_on(show)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.shows_allowed = !this.shows_allowed;
                                    cx.notify();
                                })),
                        )
                        .child(
                            button("ask-again", "Ask again")
                                .small()
                                .map(|ask| match working {
                                    true => ask.off("Stop the reply or wait for it to end"),
                                    false => ask.tip(hint),
                                })
                                .acts_on(Fixed)
                                .on_click(cx.listener(|this, _, w, cx| this.ask_again(w, cx))),
                        ),
                )
                .children(content),
        )
    }
}
