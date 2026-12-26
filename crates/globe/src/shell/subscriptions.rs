//! Provider sign-ins belong to the computer, not to a project or its settings file.
use super::{Shell, settings::Panel, welcome::Step};
use crate::{
    accounts::{self, Account, Provider},
    glyph, logo,
    models::{self, Catalog},
    press::Fixed,
    ui::{self, button},
};
use globe_core::runtime::Own;
use gpui::{prelude::*, *};
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How often the page looks for a CLI that somebody may be installing.
const LOOK_EVERY: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Subscriptions {
    claude: State,
    codex: State,
    /// Providers with a check running.
    looking: HashSet<Provider>,
    /// Waits to look for a CLI that is missing. It ends when nobody sees the page.
    waiting: Option<Task<()>>,
    /// Whether the page is the one in Settings. The welcome has only what someone
    /// needs to begin.
    pub(super) in_settings: bool,
    /// The command that was copied a moment ago.
    copied: Option<(&'static str, Task<()>)>,
    /// Every check asked for, since tests don't run the CLIs.
    #[cfg(test)]
    pub(super) asked: Vec<Provider>,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Checking,
    Ready(Account),
    SigningIn(Login),
    Incomplete,
}

struct Login {
    cancel: Arc<AtomicBool>,
    finished: async_channel::Receiver<()>,
}

fn guide(provider: Provider, install: bool) -> &'static str {
    match (provider, install) {
        // Says how to open a terminal and paste the command.
        (Provider::Claude, true) => "https://code.claude.com/docs/en/terminal-guide",
        (Provider::Claude, false) => "https://code.claude.com/docs/en/authentication",
        (Provider::Codex, true) => "https://learn.chatgpt.com/docs/codex/cli",
        (Provider::Codex, false) => "https://developers.openai.com/codex/auth/",
    }
}

/// The installers from the two pages above.
fn installer(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "curl -fsSL https://claude.ai/install.sh | bash",
        Provider::Codex => "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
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

    /// Whether an agent is installed and signed in. Nothing before both checks
    /// are back.
    pub fn ready(&self) -> Option<bool> {
        let mut known = true;
        for state in [&self.claude, &self.codex] {
            match state {
                State::Ready(Account::SignedIn(_) | Account::ApiKey) => return Some(true),
                State::Idle | State::Checking => known = false,
                _ => {}
            }
        }
        known.then_some(false)
    }

    /// Looks for a missing CLI every few seconds while the page is on screen.
    /// Drawing starts the wait, and a page that nobody sees isn't drawn again.
    fn wait_for_install(&mut self, cx: &mut Context<Self>) {
        let providers = [Provider::Claude, Provider::Codex];
        let missing: Vec<_> = providers
            .into_iter()
            .filter(|provider| matches!(self.state(*provider), State::Ready(Account::Missing)))
            .collect();
        if missing.is_empty() || self.waiting.is_some() {
            return;
        }
        self.waiting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOOK_EVERY).await;
            let arrived = cx.background_spawn(async move {
                // A test has no installer to wait for.
                cfg!(test) || missing.into_iter().any(accounts::arrived)
            });
            let arrived = arrived.await;
            let _ = this.update(cx, |view, cx| {
                view.waiting = None;
                if arrived {
                    view.look_again(cx);
                }
                cx.notify();
            });
        }));
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.check(false, cx);
    }

    /// Looks again at what was missing or signed out, in case that changed while
    /// the user was away. The old answer stays on screen until the new one.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        self.check(true, cx);
    }

    fn check(&mut self, quietly: bool, cx: &mut Context<Self>) {
        for provider in [Provider::Claude, Provider::Codex] {
            let state = self.state(provider);
            let wanted = match state {
                State::Checking | State::SigningIn(_) => false,
                State::Ready(Account::Missing | Account::SignedOut) | State::Incomplete => true,
                State::Idle | State::Ready(_) => !quietly,
            };
            if !wanted {
                continue;
            }
            if !quietly {
                *state = State::Checking;
            }
            // Refresh waits for a check that is already running.
            if !self.looking.insert(provider) {
                continue;
            }
            #[cfg(test)]
            self.asked.push(provider);
            if !cx.background_executor().is_test() {
                cx.spawn(async move |this, cx| {
                    let status = cx
                        .background_spawn(async move { accounts::account(provider) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.checked(provider, status, cx);
                    });
                })
                .detach();
            }
        }
        if !quietly {
            cx.notify();
        }
    }

    /// The answer to a check. A sign-in started since then outranks it.
    pub(super) fn checked(&mut self, provider: Provider, status: Account, cx: &mut Context<Self>) {
        self.looking.remove(&provider);
        let state = self.state(provider);
        let news = match state {
            State::Idle | State::Checking => true,
            State::Ready(before) => *before != status,
            // Still signed out, so keep the command for Terminal on screen.
            State::Incomplete => status != Account::SignedOut,
            State::SigningIn(_) => false,
        };
        if news {
            *state = State::Ready(status);
            Self::list_models(status, cx);
            cx.notify();
        }
    }

    /// What a CLI lists can change with the sign-in, and the last list can be
    /// from before the CLI was there.
    fn list_models(status: Account, cx: &mut App) {
        if matches!(status, Account::SignedIn(_) | Account::ApiKey) {
            models::refresh(cx);
        }
    }

    fn sign_in(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if !matches!(
            self.state(provider),
            State::Ready(Account::SignedOut) | State::Incomplete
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
                    if result == Account::SignedOut && !cancelled.load(Ordering::Relaxed) {
                        State::Incomplete
                    } else {
                        Self::list_models(result, cx);
                        State::Ready(result)
                    };
                cx.notify();
            });
        })
        .detach();
    }

    /// What to paste into Terminal to get this agent.
    fn install_command(provider: Provider, copied: bool, cx: &mut Context<Self>) -> Div {
        let name = provider.name();
        let command = installer(provider);
        div()
            .debug_selector(move || format!("install-{name}"))
            .mb(px(16.))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(12.))
            .pr(px(6.))
            .py(px(6.))
            .rounded(px(9.))
            .bg(ui::SUNKEN)
            .border_1()
            .border_color(ui::BORDER)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(ui::code(cx))
                    .text_size(px(12.))
                    .child(command),
            )
            .child(
                button(
                    format!("copy-install-{name}"),
                    if copied { "Copied" } else { "Copy" },
                )
                .name(format!("Copy the command that installs {name}"))
                .small()
                .acts_on(command)
                .on_click(cx.listener(|view, command: &&'static str, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string((*command).into()));
                    // Long enough to be read.
                    let rest = cx.background_executor().timer(Duration::from_secs(2));
                    let back = cx.spawn(async move |view, cx| {
                        rest.await;
                        let _ = view.update(cx, |view, cx| {
                            view.copied = None;
                            cx.notify();
                        });
                    });
                    view.copied = Some((*command, back));
                    cx.notify();
                })),
            )
    }

    fn provider_row(
        provider: Provider,
        state: &State,
        divided: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = provider.name();
        let mut row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(13.))
            .py(px(20.))
            .when(divided, |row| row.border_b_1().border_color(ui::BORDER))
            .child(logo::tile(provider, px(40.)));
        let detail = match state {
            State::Idle | State::Checking => "Checking sign-in…".to_owned(),
            State::Ready(Account::SignedIn(plan)) => account(provider, *plan),
            State::Ready(Account::ApiKey) => "Using an API key".to_owned(),
            State::Ready(Account::Missing) => match provider {
                Provider::Claude => {
                    "Not installed. Made by Anthropic, needs a paid Claude plan or an API account."
                        .to_owned()
                }
                Provider::Codex => {
                    "Not installed. Made by OpenAI, needs a ChatGPT or an API account.".to_owned()
                }
            },
            State::Ready(Account::Unknown) => "Couldn’t verify sign-in".to_owned(),
            State::Ready(Account::SignedOut) => "Signed out".to_owned(),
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
                .child(div().text_size(px(13.)).text_color(ui::MUTED).child(detail)),
        );
        match state {
            State::Idle | State::Checking => row,
            State::Ready(Account::SignedIn(_)) => row.child(
                div()
                    .debug_selector(move || format!("signed-in-{name}"))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(13.))
                    .text_color(ui::GOOD)
                    .child(div().size(px(7.)).rounded_full().bg(ui::GOOD))
                    .child("Signed in"),
            ),
            State::Ready(Account::SignedOut) | State::Incomplete => row.child(
                button(format!("sign-in-{name}"), "Sign in")
                    .name(format!("Sign in to {name}"))
                    .acts_on(Fixed)
                    .on_click(cx.listener(move |this, _, _, cx| this.sign_in(provider, cx))),
            ),
            State::SigningIn(job) => {
                let flag = job.cancel.clone();
                row.child(
                    button(format!("cancel-{name}"), "Cancel")
                        .name(format!("Cancel signing in to {name}"))
                        .acts_on(Fixed)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            flag.store(true, Ordering::Relaxed);
                            cx.notify();
                        })),
                )
            }
            State::Ready(status) => {
                let missing = *status == Account::Missing;
                let title = match missing {
                    true => "How to install",
                    false => "Sign-in help",
                };
                row.child(
                    button(format!("help-{name}"), title)
                        .gap(px(4.))
                        .child(title)
                        .child(glyph::AWAY.draw(px(14.), ui::STRONG))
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

impl Subscriptions {
    /// What Claude Code gets of the user's own setup. Each part is named by what it
    /// can do, because the second one starts programs.
    fn own_setup(cx: &mut Context<Self>) -> Div {
        let own = cx.global::<Catalog>().own();
        let row = |id, name, on: bool, next: Own, text: &'static str| {
            div()
                .flex()
                .gap(px(14.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_color(ui::TEXT)
                                .font_weight(FontWeight::MEDIUM)
                                .child(name),
                        )
                        .child(text),
                )
                .child(
                    ui::switch(id, name, on)
                        .mt(px(2.))
                        .acts_on(if on { "turn off" } else { "turn on" })
                        .on_click(move |_, _, cx| models::use_own(next, cx)),
                )
        };
        let skills = own != Own::Nothing;
        div()
            .debug_selector(|| "claude-own-setup".into())
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .text_color(ui::STRONG)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Your own Claude Code setup"),
            )
            .child(row(
                "own-skills",
                "Skills and commands",
                skills,
                if skills { Own::Nothing } else { Own::Skills },
                "Your skills, custom commands, agents and plugins, your own CLAUDE.md, and what \
                 Claude Code remembers of each project. Type / in a message to pick a skill. A \
                 skill can name tools that it uses without asking.",
            ))
            .when(skills, |setup| {
                let all = own == Own::All;
                setup.child(row(
                    "own-programs",
                    "Hooks and MCP servers",
                    all,
                    if all { Own::Skills } else { Own::All },
                    "They are programs. Your hooks run without asking, and your servers start again \
                     for each thread. Only servers that you added for all projects count, with \
                     claude mcp add --scope user.",
                ))
            })
            .child(
                "Takes effect with the next message in each thread. A project’s own skills, commands, \
                 hooks and servers stay off, because anyone can have written them. Its CLAUDE.md \
                 counts once you say so in that project. Codex always starts the MCP servers in \
                 your own config.",
            )
    }
}

impl Render for Subscriptions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let none = [&self.claude, &self.codex]
            .iter()
            .all(|state| matches!(state, State::Ready(Account::Missing)));
        self.wait_for_install(cx);
        let description = if none {
            "Globe needs one of these agents to do the work. Each is a separate program, and needs an account with its maker. Open the Terminal app, paste the command of the one you want and press Return. Globe notices when it is there, and then you can sign in here."
        } else {
            "Sign in once, for all your projects. If you use Claude Code or Codex on this computer already, Globe uses the same sign-in."
        };
        let note = |title, text| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_color(ui::TEXT)
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(text)
        };
        let own_rules = (self.in_settings
            && !matches!(self.claude, State::Ready(Account::Missing)))
        .then(|| Self::own_setup(cx));
        let privacy = note(
            "What leaves this computer",
            "Your messages, and what an agent reads or runs in your project, go to Anthropic or OpenAI under your own account. Globe collects nothing. It keeps your chats on this computer, not encrypted, and never saves your password or API key. A phone or computer you connect gets a copy of your chats. Globe Connect, if you sign in to it, passes them on sealed. Its server can’t read them, but knows your devices by name.",
        )
        .debug_selector(|| "what-leaves".into());
        let sources = [
            (Provider::Claude, &self.claude),
            (Provider::Codex, &self.codex),
        ];
        let code = ui::code(cx);
        let fallback = sources.into_iter().filter_map(|(provider, state)| {
            if !matches!(state, State::SigningIn(_) | State::Incomplete) {
                return None;
            }
            let command = match provider {
                Provider::Claude => "claude auth login --claudeai",
                Provider::Codex => "codex login",
            };
            let message = "If the browser didn’t open, cancel any pending sign-in, run this in Terminal, then refresh.";
            Some(
                div()
                    .mt(px(14.))
                    .text_size(px(13.))
                    .text_color(ui::MUTED)
                    .child(message)
                    .child(
                        div()
                            .mt(px(6.))
                            .font_family(code.clone())
                            .text_size(px(12.))
                            .text_color(ui::STRONG)
                            .child(command),
                    ),
            )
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
                    .debug_selector(move || if none { "needs-cli" } else { "sign-ins" }.into())
                    .mb(px(12.))
                    .text_color(ui::MUTED)
                    .child(description),
            )
            .children(sources.map(|(provider, state)| {
                let copied = self.copied.as_ref();
                let copied = copied.is_some_and(|(command, _)| *command == installer(provider));
                div()
                    .child(Self::provider_row(provider, state, !none, cx))
                    .when(none, |s| {
                        s.border_b_1()
                            .border_color(ui::BORDER)
                            .child(Self::install_command(provider, copied, cx))
                    })
            }))
            .children(fallback)
            .child(
                div()
                    .mt(px(23.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(ui::MUTED)
                    .children(own_rules)
                    .child(privacy),
            )
    }
}

impl Shell {
    /// Someone who left to install a CLI or to sign in finds the rows up to date.
    pub(super) fn follow_return(window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_activation(window, |shell, window, cx| {
            shell.look_at_board(window, cx);
            if window.is_window_active() && shell.talk.is_some() {
                // No chat is on screen to look after a `git init`.
                let space = &shell.spaces[shell.active];
                let chat = space.threads[space.selected].clone();
                chat.update(cx, |chat, cx| chat.look_for_repository(cx));
            }
            let on_screen =
                shell.welcome == Some(Step::Accounts) || shell.panel == Some(Panel::Subscriptions);
            if window.is_window_active() && on_screen {
                shell
                    .subscriptions
                    .update(cx, |view, cx| view.look_again(cx));
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Account, State, Subscriptions};
    use gpui::{Modifiers, MouseButton, TestAppContext};
    use std::sync::atomic::Ordering;

    #[gpui::test]
    fn sign_in_is_explicit_and_cancel_does_not_affect_the_other_provider(cx: &mut TestAppContext) {
        let (accounts, cx) = cx.add_window_view(|_, cx| {
            crate::initialize(cx);
            let mut view = Subscriptions::new(cx);
            view.claude = State::Ready(Account::SignedOut);
            view.codex = State::Ready(Account::SignedIn(None));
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
            assert!(matches!(view.codex, State::Ready(Account::SignedIn(None))));
        });
    }

    #[gpui::test]
    fn cancel_does_not_start_a_new_sign_in_when_the_old_one_fails(cx: &mut TestAppContext) {
        let (accounts, cx) = cx.add_window_view(|_, cx| {
            crate::initialize(cx);
            let mut view = Subscriptions::new(cx);
            view.claude = State::Ready(Account::SignedOut);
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
