//! What the user has let the agent do without asking until its process ends.
//! It is kept with the running agent, so whatever ends that process forgets it,
//! and none of it is saved.

use super::{Chat, requests::Verdict, view::button};
use crate::press::{Fixed, Press};
use globe_core::{
    readable,
    session::{Command, Decision, Event, Grant, RequestId},
};
use gpui::{prelude::*, *};
use gpui_component::tooltip::Tooltip;

/// Each grant in words, with the command, path or host under it. A long list
/// scrolls inside `max_height`, its heading with it, and says that there is more.
fn list(
    key: SharedString,
    heading: Option<String>,
    grants: &[Grant],
    max_height: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let lines = grants.iter().map(|grant| {
        let (words, value) = readable::grant(grant);
        // A short value fits beside its words. A long one goes under them.
        let beside = value
            .as_ref()
            .is_some_and(|value| !value.contains('\n') && words.len() + value.len() <= 60);
        let value = value.map(|value| {
            div()
                .min_w_0()
                .when(!beside, |el| el.pl(px(10.)))
                .font_family("Menlo")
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
            .child(div().text_color(rgb(0xc3c1cf)).child(words))
            .children(value)
    });
    let content = div()
        .id("grants")
        .min_h_0()
        .max_h(max_height)
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(heading.map(|heading| {
            div()
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .child(heading)
        }))
        .children(lines);
    crate::readable::with_more_below(key, content, window, cx)
}

impl Chat {
    /// Notes what an answer that has reached the agent allows from now on.
    pub(super) fn remember_grants(&mut self, event: &Event) {
        let Event::Sent(Command::Answer {
            decision: Decision::AllowForSession { grants, .. },
            ..
        }) = event
        else {
            return;
        };
        let Some(agent) = &mut self.agent else { return };
        for grant in grants {
            if !agent.allowed.contains(grant) {
                agent.allowed.push(grant.clone());
            }
        }
    }

    /// The part of a request's card that says what "Allow for session" would
    /// allow, over the button itself.
    pub(super) fn session_offer(
        &self,
        request: &RequestId,
        grants: &[Grant],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let provider = self.active_provider().name();
        let key = SharedString::from(format!("offer-{}", request.as_str()));
        let heading = format!("“Allow for session” covers, while {provider} runs:");
        let height = window.viewport_size().height * 0.12;
        div()
            .debug_selector(|| "session-offer".into())
            .flex()
            .flex_col()
            // The request above gives up height first, so this stays in view.
            .flex_shrink_0()
            .pt(px(8.))
            .border_t_1()
            .border_color(rgb(0x4a4558))
            .child(list(key, Some(heading), grants, height, window, cx))
    }

    pub(super) fn session_button(
        &self,
        request: &RequestId,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let provider = self.active_provider().name();
        let forgets = format!(
            "{provider} forgets this when it restarts, as when you settle or archive \
             the thread, change its model or effort, or quit Globe"
        );
        button("allow-session", "Allow for session")
            .tooltip(move |window, cx| Tooltip::new(forgets.clone()).build(window, cx))
            .acts_on(request.clone())
            .on_click(cx.listener(|this, id, w, cx| this.answer(id, Verdict::Session, w, cx)))
    }

    /// Ends the agent, so that the next message starts one that asks again.
    fn ask_again(&mut self, cx: &mut Context<Self>) {
        if self.agent_active() {
            return;
        }
        self.agent = None;
        cx.notify();
    }

    /// A reminder that anything is allowed.
    pub(super) fn allowed_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let grants = self.agent.as_ref()?.allowed.clone();
        // A request card needs the room more, so this waits until it is answered.
        if grants.is_empty() || self.request_id().is_some() {
            return None;
        }
        let provider = self.active_provider().name();
        let working = self.agent_active();
        let hint = if working {
            "Stop the reply or wait for it to end".to_owned()
        } else {
            format!("Restarts {provider} for your next message. Anything it left running stops")
        };
        let height = window.viewport_size().height * 0.12;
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
                                .when(working, |s| s.opacity(0.45))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(hint.clone()).build(window, cx)
                                })
                                .acts_on(Fixed)
                                .on_click(cx.listener(|this, _, _, cx| this.ask_again(cx))),
                        ),
                )
                .child(list(
                    "allowed-list".into(),
                    None,
                    &grants,
                    height,
                    window,
                    cx,
                )),
        )
    }
}
