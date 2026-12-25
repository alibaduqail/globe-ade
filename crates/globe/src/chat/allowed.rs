//! What the user has let the agent do without asking until its process ends,
//! on screen. The engine keeps it with the running agent. This draws it and
//! offers to give it.

use super::{Chat, requests::Verdict};
use crate::{
    press::Fixed,
    ui::{self, Button, button},
};
use globe_core::{
    readable,
    session::{Grant, RequestId},
};
use globe_engine::thread::{Action, Thread};
use gpui::{prelude::*, *};

/// Each grant in words, with the command, path or host it applies to.
fn lines(grants: &[Grant], cx: &App) -> impl Iterator<Item = Div> {
    let code = ui::code(cx);
    grants.iter().map(move |grant| {
        let (words, value) = readable::grant(grant);
        // A short value fits beside its words. A long one goes under them.
        let beside = value
            .as_ref()
            .is_some_and(|value| !value.contains('\n') && words.len() + value.len() <= 60);
        let value = value.map(|value| {
            div()
                .min_w_0()
                .when(!beside, |el| el.pl(px(10.)))
                .font_family(code.clone())
                .text_size(px(12.))
                .child(value)
        });
        div()
            .flex()
            .flex_shrink_0()
            .map(|el| match beside {
                true => el.items_baseline().gap(px(8.)),
                false => el.flex_col(),
            })
            .child(div().text_color(ui::MUTED).child(words))
            .children(value)
    })
}

impl Chat {
    /// The part of a request's card that says what "Allow for session" would
    /// allow.
    pub(super) fn session_offer(&self, grants: &[Grant], cx: &App) -> Div {
        let provider = self.thread.read(Thread::active_provider).name();
        div()
            .debug_selector(|| "session-offer".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(4.))
            .mt(px(4.))
            .pt(px(8.))
            .border_t_1()
            .border_color(rgb(0x4a4558))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                "“Allow for session” covers, while {provider} runs:"
            )))
            .children(lines(grants, cx))
    }

    /// It waits until the end of the card has been in view, because what it
    /// covers is written there.
    pub(super) fn session_button(
        &self,
        request: &RequestId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Button {
        let provider = self.thread.read(Thread::active_provider).name();
        let key = super::answer_keys::scroll_key(request);
        let scroll = crate::readable::scroll_handle(key, window, cx);
        let unread = crate::readable::more_below(&scroll);
        let hint = format!(
            "{provider} forgets this when it restarts, as when you settle or archive \
             the thread, change its model, effort or permissions, or quit Globe"
        );
        button("allow-session", "Allow for session")
            .map(|allow| match unread {
                true => allow.off("Scroll to the end to read what it covers"),
                false => allow.tip(hint),
            })
            .acts_on(request.clone())
            .on_click(cx.listener(move |this, id, w, cx| {
                if !crate::readable::more_below(&scroll) {
                    this.answer(id, Verdict::Session, w, cx)
                }
            }))
    }

    /// Ends the agent, so that the next message starts one that asks again.
    fn ask_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It refuses while a reply runs, which the dimmed button shows.
        let _ = self.thread.desk(Action::AskAgain);
        self.hear(window, cx);
    }

    /// A reminder that anything is allowed.
    pub(super) fn allowed_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let (grants, asking) = self.thread.read(|thread| {
            let asking = thread.request_id().is_some();
            (thread.allowed().to_vec(), asking)
        });
        // A request card needs the room more, so this waits until it is answered.
        if grants.is_empty() || asking {
            return None;
        }
        let provider = self.thread.read(Thread::active_provider).name();
        let working = self.thread.busy();
        let hint =
            format!("Restarts {provider} for your next message. Anything it left running stops");
        let content = div()
            .id("grants")
            .min_h_0()
            .max_h(window.viewport_size().height * 0.12)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(lines(&grants, cx));
        Some(
            div()
                .debug_selector(|| "allowed".into())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(4.))
                .px(px(13.))
                .py(px(9.))
                .rounded(px(12.))
                .border_1()
                .border_color(rgb(0x645b79))
                .text_size(px(13.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Allowed until {provider} restarts")),
                        )
                        .child(
                            button("ask-again", "Ask again")
                                .map(|ask| match working {
                                    true => ask.off("Stop the reply or wait for it to end"),
                                    false => ask.tip(hint),
                                })
                                .acts_on(Fixed)
                                .on_click(cx.listener(|this, _, w, cx| this.ask_again(w, cx))),
                        ),
                )
                .child(crate::readable::with_more_below(
                    "allowed-list".into(),
                    content,
                    window,
                    cx,
                )),
        )
    }
}
