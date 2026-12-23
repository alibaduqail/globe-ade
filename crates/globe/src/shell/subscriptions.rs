//! Provider sign-ins belong to the computer, not to a project or its settings file.
use super::settings::button;
use crate::{
    accounts::{self, Provider, Status},
    logo,
    press::{Fixed, Press},
};
use gpui::{prelude::*, *};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(super) struct Subscriptions {
    claude: State,
    codex: State,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Checking,
    Ready(Status),
    SigningIn(Login),
    Incomplete,
}

struct Login {
    cancel: Arc<AtomicBool>,
    finished: async_channel::Receiver<()>,
}

fn guide(provider: Provider, install: bool) -> &'static str {
    match (provider, install) {
        (Provider::Claude, true) => "https://code.claude.com/docs/en/quickstart",
        (Provider::Claude, false) => "https://code.claude.com/docs/en/authentication",
        (Provider::Codex, true) => "https://developers.openai.com/codex/cli/",
        (Provider::Codex, false) => "https://developers.openai.com/codex/auth/",
    }
}

fn account(provider: Provider, plan: Option<&str>) -> String {
    match (provider, plan) {
        (Provider::Claude, Some(plan)) => format!("Claude {plan}"),
        (Provider::Claude, None) => "Claude account".to_owned(),
        (Provider::Codex, _) => "ChatGPT account".to_owned(),
    }
}

impl Subscriptions {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_app_quit(|this, _| {
            this.cancel();
            let pending = [&this.claude, &this.codex]
                .into_iter()
                .filter_map(|state| {
                    if let State::SigningIn(job) = state {
                        Some(job.finished.clone())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            async move {
                for finished in pending {
                    let _ = finished.recv().await;
                }
            }
        })
        .detach();
        Self::default()
    }

    fn state(&mut self, provider: Provider) -> &mut State {
        match provider {
            Provider::Claude => &mut self.claude,
            Provider::Codex => &mut self.codex,
        }
    }

    fn cancel(&self) {
        for state in [&self.claude, &self.codex] {
            if let State::SigningIn(job) = state {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        for provider in [Provider::Claude, Provider::Codex] {
            if matches!(self.state(provider), State::Checking | State::SigningIn(_)) {
                continue;
            }
            *self.state(provider) = State::Checking;
            if !cx.background_executor().is_test() {
                cx.spawn(async move |this, cx| {
                    let status = cx
                        .background_spawn(async move { accounts::status(provider) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if matches!(view.state(provider), State::Checking) {
                            *view.state(provider) = State::Ready(status);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn sign_in(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if !matches!(
            self.state(provider),
            State::Ready(Status::SignedOut) | State::Incomplete
        ) {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let (done, finished) = async_channel::bounded(1);
        *self.state(provider) = State::SigningIn(Login {
            cancel: cancelled.clone(),
            finished,
        });
        cx.notify();
        if cx.background_executor().is_test() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let flag = cancelled.clone();
            let result = cx
                .background_spawn(async move {
                    let status = accounts::login(provider, &flag);
                    drop(done);
                    status
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                *view.state(provider) =
                    if result == Status::SignedOut && !cancelled.load(Ordering::Relaxed) {
                        State::Incomplete
                    } else {
                        State::Ready(result)
                    };
                cx.notify();
            });
        })
        .detach();
    }

    fn provider_row(provider: Provider, state: &State, cx: &mut Context<Self>) -> Div {
        let name = provider.name();
        let mut row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(13.))
            .py(px(20.))
            .border_b_1()
            .border_color(rgba(0xffffff16))
            .child(logo::tile(provider));
        let detail = match state {
            State::Idle | State::Checking => "Checking sign-in…".to_owned(),
            State::Ready(Status::SignedIn(plan)) => account(provider, *plan),
            State::Ready(Status::ApiKey) => "Using an API key".to_owned(),
            State::Ready(Status::Missing) => "CLI not found".to_owned(),
            State::Ready(Status::Unavailable) => "Couldn’t verify sign-in".to_owned(),
            State::Ready(Status::SignedOut) => "Signed out".to_owned(),
            State::SigningIn(job) if job.cancel.load(Ordering::Relaxed) => "Cancelling…".to_owned(),
            State::SigningIn(_) => "Finish in your browser".to_owned(),
            State::Incomplete => "Sign-in didn’t finish".to_owned(),
        };
        row = row.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(0xb2b0bf))
                        .child(detail),
                ),
        );
        match state {
            State::Idle | State::Checking => row,
            State::Ready(Status::SignedIn(_)) => row.child(
                div()
                    .debug_selector(move || format!("signed-in-{name}"))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(13.))
                    .text_color(rgb(0x93dfba))
                    .child(div().size(px(7.)).rounded_full().bg(rgb(0x85d9ae)))
                    .child("Signed in"),
            ),
            State::Ready(Status::SignedOut) | State::Incomplete => row.child(
                button(name, "Sign in")
                    .debug_selector(move || format!("sign-in-{name}"))
                    .acts_on(Fixed)
                    .on_click(cx.listener(move |this, _, _, cx| this.sign_in(provider, cx))),
            ),
            State::SigningIn(job) => {
                let flag = job.cancel.clone();
                row.child(
                    button(name, "Cancel")
                        .debug_selector(move || format!("cancel-{name}"))
                        .acts_on(Fixed)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            flag.store(true, Ordering::Relaxed);
                            cx.notify();
                        })),
                )
            }
            State::Ready(status) => {
                let missing = *status == Status::Missing;
                row.child(
                    button(
                        name,
                        if missing {
                            "Setup guide ↗"
                        } else {
                            "Sign-in help ↗"
                        },
                    )
                    .acts_on(guide(provider, missing))
                    .on_click(|url, _, cx| cx.open_url(url)),
                )
            }
        }
    }
}

impl Drop for Subscriptions {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Render for Subscriptions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let description = "Sign in with Claude or ChatGPT for all your spaces. Globe checks for existing CLI sign-ins on this computer.";
        let note = "Each tool manages its own credentials. Globe doesn’t save tokens or API keys.";
        let sources = [
            (Provider::Claude, &self.claude),
            (Provider::Codex, &self.codex),
        ];
        let fallback=sources.into_iter().filter_map(|(provider,state)|{
            if !matches!(state,State::SigningIn(_)|State::Incomplete){return None;}
            let command=match provider {Provider::Claude=>"claude auth login --claudeai",Provider::Codex=>"codex login"};
            let message="If the browser didn’t open, cancel any pending sign-in, run this in Terminal, then refresh.";
            Some(div().mt(px(14.)).text_size(px(13.)).text_color(rgb(0xc6c4d0))
                .child(message)
                .child(div().mt(px(6.)).font_family("Menlo").text_size(px(12.)).text_color(rgb(0xd9c7ff)).child(command)))
        });
        div()
            .debug_selector(|| "accounts".into())
            .w_full()
            .flex()
            .flex_col()
            .text_size(px(14.))
            .line_height(px(21.))
            .child(
                div()
                    .mb(px(12.))
                    .text_color(rgb(0xc6c4d0))
                    .child(description),
            )
            .children(sources.map(|(provider, state)| Self::provider_row(provider, state, cx)))
            .children(fallback)
            .child(
                div()
                    .mt(px(23.))
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(rgb(0xaaa9b7))
                    .child(note),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{State, Status, Subscriptions};
    use gpui::{Modifiers, MouseButton, TestAppContext};
    use std::sync::atomic::Ordering;

    #[gpui::test]
    fn sign_in_is_explicit_and_cancel_does_not_affect_the_other_provider(cx: &mut TestAppContext) {
        let (accounts, cx) = cx.add_window_view(|_, cx| {
            let mut view = Subscriptions::new(cx);
            view.claude = State::Ready(Status::SignedOut);
            view.codex = State::Ready(Status::SignedIn(None));
            view
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("signed-in-Codex").is_some());
        assert!(cx.debug_bounds("sign-in-Codex").is_none());
        let button = cx.debug_bounds("sign-in-Claude Code").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        let cancel = cx.debug_bounds("cancel-Claude Code").unwrap();
        cx.simulate_click(cancel.center(), Modifiers::default());
        accounts.read_with(cx, |view, _| {
            assert!(
                matches!(&view.claude,State::SigningIn(job) if job.cancel.load(Ordering::Relaxed))
            );
            assert!(matches!(view.codex, State::Ready(Status::SignedIn(None))));
        });
    }

    #[gpui::test]
    fn cancel_does_not_start_a_new_sign_in_when_the_old_one_fails(cx: &mut TestAppContext) {
        let (accounts, cx) = cx.add_window_view(|_, cx| {
            let mut view = Subscriptions::new(cx);
            view.claude = State::Ready(Status::SignedOut);
            view
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("sign-in-Claude Code").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        let cancel = cx.debug_bounds("cancel-Claude Code").unwrap().center();
        cx.simulate_mouse_down(cancel, MouseButton::Left, Modifiers::default());
        accounts.update(cx, |view, cx| {
            view.claude = State::Incomplete;
            cx.notify();
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("sign-in-Claude Code").unwrap();
        assert!(button.contains(&cancel));
        cx.simulate_mouse_up(cancel, MouseButton::Left, Modifiers::default());
        accounts.read_with(cx, |view, _| {
            assert!(matches!(view.claude, State::Incomplete));
        });
        cx.simulate_click(cancel, Modifiers::default());
        accounts.read_with(cx, |view, _| {
            assert!(matches!(view.claude, State::SigningIn(_)));
        });
    }
}
