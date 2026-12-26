//! One GitHub.com account for the desktop, shared with GitHub CLI.
use crate::press::Fixed;
use crate::ui::{self, button};
use globe_core::git::github::{self, Account};
use gpui::{prelude::*, *};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(super) struct AccountView {
    state: State,
    cancel_flag: Arc<AtomicBool>,
    /// Closes once the sign-in that was started last has ended its process.
    finished: Option<async_channel::Receiver<()>>,
}

#[derive(Default)]
enum State {
    #[default]
    Checking,
    Ready(Account),
    SigningIn(Option<String>),
    Incomplete,
}

impl AccountView {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        // Globe would otherwise be gone before `gh` was told to end.
        cx.on_app_quit(|this, _| {
            this.cancel();
            let finished = this.finished.take();
            async move {
                if let Some(finished) = finished {
                    let _ = finished.recv().await;
                }
            }
        })
        .detach();
        Self::default()
    }

    pub(super) fn cancel(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        self.state = State::Checking;
    }

    pub(super) fn check(&mut self, cx: &mut Context<Self>) {
        self.start(false, cx);
    }

    fn start(&mut self, login: bool, cx: &mut Context<Self>) {
        self.cancel();
        self.state = if login {
            State::SigningIn(None)
        } else {
            State::Checking
        };
        let flag = Arc::new(AtomicBool::new(false));
        self.cancel_flag = flag.clone();
        cx.notify();
        if cx.background_executor().is_test() {
            return;
        }
        let (done, finished) = async_channel::bounded::<()>(1);
        if login {
            self.finished = Some(finished);
        }
        cx.spawn(async move |this, cx| {
            let (send, receive) = async_channel::bounded(1);
            let cancelled = flag.clone();
            let task = cx.background_spawn(async move {
                let _done = done;
                if login {
                    github::sign_in(
                        || cancelled.load(Ordering::Relaxed),
                        |code| {
                            let _ = send.try_send(code);
                        },
                    )
                } else {
                    github::account()
                }
            });
            if login
                && let Ok(code) = receive.recv().await
                && !flag.load(Ordering::Relaxed)
            {
                let _ = this.update(cx, |view, cx| {
                    view.state = State::SigningIn(Some(code));
                    cx.notify();
                });
            }
            let result = task.await;
            if !flag.load(Ordering::Relaxed) {
                let _ = this.update(cx, |view, cx| {
                    view.state =
                        if login && matches!(result, Account::Unavailable | Account::SignedOut) {
                            State::Incomplete
                        } else {
                            State::Ready(result)
                        };
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Drop for AccountView {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Render for AccountView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = div().w_full().flex().flex_col().gap(px(16.))
            .text_size(px(14.)).line_height(px(21.)).text_color(ui::TEXT)
            .debug_selector(|| "github-account-panel".into())
            .child("Use GitHub.com to open pull requests, check builds and review comments across your projects.");
        let mut controls = div().flex().flex_wrap().items_center().gap(px(8.));
        let title = match &self.state {
            State::Checking => "Checking GitHub account…".to_owned(),
            State::Ready(Account::Connected(name)) => format!("Signed in as @{name}"),
            State::Ready(Account::Missing) => "Install GitHub CLI to sign in".to_owned(),
            State::Ready(Account::SignedOut) => "Signed out".to_owned(),
            State::Ready(Account::Unavailable) => {
                "Couldn’t check your account. Refresh once you are online, or sign in again."
                    .to_owned()
            }
            State::SigningIn(None) => "Requesting a sign-in code…".to_owned(),
            State::SigningIn(Some(_)) => {
                "Enter this code on GitHub to finish signing in.".to_owned()
            }
            State::Incomplete => {
                "Sign-in didn’t finish. Refresh to check your account or try again.".to_owned()
            }
        };
        let mut card = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(ui::SUNKEN)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title));
        match &self.state {
            State::SigningIn(code) => {
                if let Some(code) = code {
                    card = card.child(
                        div()
                            .text_size(px(22.))
                            .line_height(px(30.))
                            .child(code.clone()),
                    );
                    controls = controls.child(
                        button("github-device", "Copy code and open GitHub")
                            .acts_on(code.clone())
                            .on_click(|code: &String, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                                cx.open_url("https://github.com/login/device");
                            }),
                    );
                }
                controls = controls.child(
                    button("github-cancel", "Cancel")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
                );
            }
            State::Checking => {}
            _ => {
                match &self.state {
                    State::Ready(Account::Missing) => {
                        #[cfg(target_os = "linux")]
                        let install = "On Ubuntu, run sudo apt install gh, then refresh.";
                        #[cfg(not(target_os = "linux"))]
                        let install = "Install gh using the setup guide, then refresh.";
                        card = card.child(install);
                        controls = controls.child(
                            button("github-install", "Installation guide")
                                .acts_on(Fixed)
                                .on_click(|_, _, cx| cx.open_url("https://cli.github.com/")),
                        );
                    }
                    State::Ready(Account::Connected(name)) => {
                        let url = format!("https://github.com/{name}");
                        controls = controls.child(
                            button("github-profile", "View profile")
                                .acts_on(url)
                                .on_click(|url: &String, _, cx| cx.open_url(url)),
                        );
                    }
                    State::Ready(Account::SignedOut | Account::Unavailable) | State::Incomplete => {
                        controls = controls.child(
                            button("github-login", "Sign in with GitHub")
                                .main()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|this, _, _, cx| this.start(true, cx))),
                        );
                    }
                    _ => {}
                }
                controls = controls.child(
                    button("github-check", "Refresh")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
                );
            }
        }
        panel = panel.child(card.child(controls));
        panel.child(div().text_size(px(13.)).text_color(ui::MUTED)
            .child("Globe uses the active GitHub CLI account on this computer. Signing in also connects the CLI. GitHub CLI manages the credentials."))
            .child("Open a Git project and click GitHub in the thread toolbar to review a pull request.")
    }
}

#[cfg(test)]
mod tests {
    use super::{Account, AccountView, State};
    use gpui::{Modifiers, TestAppContext, px, size};
    use std::sync::atomic::Ordering;

    #[gpui::test]
    fn sign_in_requires_a_click_and_leaving_discards_the_code(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| AccountView::new(cx));
        cx.simulate_resize(size(px(392.), px(420.)));
        for (account, control) in [
            (Account::Missing, "github-install"),
            (Account::Connected("octocat".into()), "github-profile"),
            (Account::Unavailable, "github-login"),
            (Account::SignedOut, "github-login"),
        ] {
            view.update(cx, |view, cx| {
                view.state = State::Ready(account);
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds(control).is_some());
            assert!(cx.debug_bounds("github-device").is_none());
        }
        let at = cx.debug_bounds("github-login").unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        let flag = view.update(cx, |view, cx| {
            assert!(matches!(view.state, State::SigningIn(None)));
            view.state = State::SigningIn(Some("ABCD-1234".into()));
            cx.notify();
            view.cancel_flag.clone()
        });
        cx.run_until_parked();
        let open = cx.debug_bounds("github-device").unwrap();
        let cancel = cx.debug_bounds("github-cancel").unwrap();
        assert!(open.right() <= px(392.));
        assert!(open.right() <= cancel.left() || open.bottom() <= cancel.top());
        cx.simulate_click(cancel.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(flag.load(Ordering::Relaxed));
        assert!(cx.debug_bounds("github-device").is_none());
    }
}
