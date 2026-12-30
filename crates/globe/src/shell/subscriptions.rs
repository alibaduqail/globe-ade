//! Provider sign-ins belong to the computer, not to a project or its settings file.
use super::{Shell, settings::Panel, welcome::Step};
use crate::{
    accounts::{
        self, Provider, Status,
        maintenance::{Event, Manager},
    },
    glyph, logo,
    models::{self, Catalog},
    press::Fixed,
    ui::{self, button},
};
use globe_core::login_shell::managed::Cli;
use globe_core::policy;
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
    maintenance: Option<(Provider, Entity<Manager>)>,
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
    Disabled(String),
    Checking,
    Ready(Status),
    SigningIn(Login),
    Incomplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Readiness {
    Checking,
    Unavailable,
    Ready(Provider),
}

fn may_install(provider: Provider) -> bool {
    provider
        .driver()
        .is_some_and(|driver| policy::current().may_install(driver).is_ok())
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
        (Provider::Acp, _) => "https://agentclientprotocol.com/",
        (Provider::Codex, true) => "https://learn.chatgpt.com/docs/codex/cli",
        (Provider::Codex, false) => "https://developers.openai.com/codex/auth/",
    }
}

/// The installers from the two pages above.
fn installer(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "curl -fsSL https://claude.ai/install.sh | bash",
        Provider::Acp => "Use the agent’s own installer",
        Provider::Codex => {
            "curl -fsSL https://chatgpt.com/codex/install.sh | CODEX_NON_INTERACTIVE=1 sh"
        }
    }
}

fn account(provider: Provider, plan: Option<&str>) -> String {
    match (provider, plan) {
        (Provider::Claude, Some(plan)) => format!("Claude {plan}"),
        (Provider::Claude, None) => "Claude account".to_owned(),
        (Provider::Codex, _) => "ChatGPT account".to_owned(),
        (Provider::Acp, _) => "Agent-managed account".into(),
    }
}

impl Subscriptions {
    fn manage_cli(&mut self, provider: Provider, cli: Cli, cx: &mut Context<Self>) {
        if self.maintenance.is_some() {
            return;
        }
        let manager = cx.new(|cx| Manager::begin(cli, cx));
        cx.subscribe(&manager, |this, _, event, cx| {
            match event {
                Event::Closed => this.maintenance = None,
                Event::Changed => this.refresh(cx),
            }
            cx.notify();
        })
        .detach();
        self.maintenance = Some((provider, manager));
        cx.notify();
    }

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
        let mut view = Self::default();
        for provider in [Provider::Claude, Provider::Codex] {
            if let Some(driver) = provider.driver()
                && let Err(reason) = policy::current().driver(driver)
                && let Some(state) = view.state(provider)
            {
                *state = State::Disabled(reason);
            }
        }
        view
    }

    fn state(&mut self, provider: Provider) -> Option<&mut State> {
        match provider {
            Provider::Claude => Some(&mut self.claude),
            Provider::Codex => Some(&mut self.codex),
            Provider::Acp => None,
        }
    }

    fn cancel(&self) {
        for state in [&self.claude, &self.codex] {
            if let State::SigningIn(job) = state {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Keep Claude as the first choice when both providers are signed in.
    pub(super) fn readiness(&self) -> Readiness {
        let mut result = Readiness::Unavailable;
        for (provider, state) in [
            (Provider::Claude, &self.claude),
            (Provider::Codex, &self.codex),
        ] {
            match state {
                State::Ready(Status::SignedIn(_) | Status::ApiKey) => {
                    return Readiness::Ready(provider);
                }
                State::Idle | State::Checking => result = Readiness::Checking,
                _ => {}
            }
        }
        result
    }

    /// Looks for a missing CLI every few seconds while the page is on screen.
    /// Drawing starts the wait, and a page that nobody sees isn't drawn again.
    fn wait_for_install(&mut self, cx: &mut Context<Self>) {
        let providers = [Provider::Claude, Provider::Codex];
        let missing: Vec<_> = providers
            .into_iter()
            .filter(|provider| matches!(self.state(*provider), Some(State::Ready(Status::Missing))))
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
            let Some(state) = self.state(provider) else {
                continue;
            };
            let wanted = match state {
                State::Disabled(_) | State::Checking | State::SigningIn(_) => false,
                State::Ready(Status::Missing | Status::SignedOut) | State::Incomplete => true,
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
                        .background_spawn(async move { accounts::status(provider) })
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
    pub(super) fn checked(&mut self, provider: Provider, status: Status, cx: &mut Context<Self>) {
        self.looking.remove(&provider);
        let Some(state) = self.state(provider) else {
            return;
        };
        let news = match state {
            State::Idle | State::Checking => true,
            State::Ready(before) => *before != status,
            // Still signed out, so keep the command for Terminal on screen.
            State::Incomplete => status != Status::SignedOut,
            State::Disabled(_) | State::SigningIn(_) => false,
        };
        if news {
            *state = State::Ready(status);
            Self::list_models(status, cx);
            cx.notify();
        }
    }

    /// What a CLI lists can change with the sign-in, and the last list can be
    /// from before the CLI was there.
    fn list_models(status: Status, cx: &mut App) {
        if matches!(status, Status::SignedIn(_) | Status::ApiKey) {
            models::refresh(cx);
        }
    }

    fn sign_in(&mut self, provider: Provider, cx: &mut Context<Self>) {
        let Some(state) = self.state(provider) else {
            return;
        };
        if !matches!(state, State::Ready(Status::SignedOut) | State::Incomplete) {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let (done, finished) = async_channel::bounded(1);
        *state = State::SigningIn(Login {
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
                let Some(state) = view.state(provider) else {
                    return;
                };
                *state = if result == Status::SignedOut && !cancelled.load(Ordering::Relaxed) {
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
    fn install_command(
        provider: Provider,
        copied: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = provider.name();
        let command = installer(provider);
        div()
            .debug_selector(move || format!("install-{name}"))
            .mb(px(if compact { 8. } else { 16. }))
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
        &self,
        provider: Provider,
        state: &State,
        divided: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = provider.name();
        let mut row = div()
            .debug_selector(move || format!("provider-{name}"))
            .w_full()
            .flex()
            .items_center()
            .gap(px(13.))
            .py(px(if compact { 8. } else { 20. }))
            .when(divided, |row| row.border_b_1().border_color(ui::BORDER))
            .child(logo::tile(provider));
        let installable = may_install(provider);
        let detail = match state {
            State::Disabled(reason) => reason.clone(),
            State::Idle | State::Checking => "Checking sign-in…".to_owned(),
            State::Ready(Status::SignedIn(plan)) => account(provider, *plan),
            State::Ready(Status::ApiKey) => "Using an API key".to_owned(),
            State::Ready(Status::Missing) if !installable => {
                "The managed CLI is unavailable. Contact your administrator.".into()
            }
            State::Ready(Status::Missing) => match provider {
                Provider::Acp => "Check your local command.".into(),
                Provider::Claude => "Not installed. Requires a Claude plan or API account.".into(),
                Provider::Codex => "Not installed. Requires a ChatGPT or API account.".into(),
            },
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
                .child(div().text_size(px(13.)).text_color(ui::MUTED).child(detail)),
        );
        let missing = matches!(state, State::Ready(Status::Missing));
        let cli = match provider {
            Provider::Claude => Some(Cli::Claude),
            Provider::Codex => Some(Cli::Codex),
            Provider::Acp => None,
        };
        if let Some(cli) = cli
            && Cli::supported()
            && installable
            && (missing || self.in_settings)
            && matches!(state, State::Ready(_) | State::Incomplete)
        {
            let title = if missing {
                "Install…"
            } else {
                "Manage CLI…"
            };
            row = row.child(
                button(format!("manage-cli-{}", cli.command()), title)
                    .small()
                    .name(format!("{title} {name}"))
                    .when(self.maintenance.is_some(), |b| {
                        b.off("Finish the current setup first.")
                    })
                    .acts_on((cli.command(), title))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.manage_cli(provider, cli, cx)),
                    ),
            );
        }
        match state {
            State::Disabled(_) | State::Idle | State::Checking => row,
            State::Ready(Status::Missing) if !installable => row,
            State::Ready(Status::SignedIn(_)) => row.child(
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
            State::Ready(Status::SignedOut) | State::Incomplete => row.child(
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
                let missing = *status == Status::Missing;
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = !self.in_settings && window.viewport_size().height < px(640.);
        self.wait_for_install(cx);
        let sources = [
            (Provider::Claude, &self.claude),
            (Provider::Codex, &self.codex),
        ];
        let none = sources.into_iter().all(|(provider, state)| {
            matches!(state, State::Ready(Status::Missing)) && may_install(provider)
        });
        let description = if sources
            .iter()
            .any(|(_, state)| matches!(state, State::Disabled(_)))
        {
            "Your organization limits which coding agents you can use. See Settings → Managed policy."
        } else if none && Cli::supported() {
            "Install a private copy in Globe or use Terminal. Then sign in here."
        } else if none {
            "To install an agent, run its command in Terminal. Then sign in here."
        } else {
            "Globe uses your existing Claude Code and Codex sign-ins across projects."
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
            && !matches!(
                self.claude,
                State::Disabled(_) | State::Ready(Status::Missing)
            ))
        .then(|| Self::own_setup(cx));
        let privacy = note(
            "What leaves this computer",
            "Globe stores local chats unencrypted. Agents can send prompts and project files to their providers. Connected chats run on your chosen T3 server. A paired phone receives copies of local chats.",
        )
        .debug_selector(|| "what-leaves".into());
        let code = ui::code(cx);
        let fallback = sources.into_iter().filter_map(|(provider, state)| {
            if !matches!(state, State::SigningIn(_) | State::Incomplete)
                || provider.driver().is_some_and(|driver| policy::current().pinned_binary(driver).is_some()) {
                return None;
            }
            let command = match provider {
                Provider::Claude => "claude auth login --claudeai",
                Provider::Codex => "codex login",
                Provider::Acp => return None,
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
            .line_height(px(if compact { 18. } else { 21. }))
            .child(
                div()
                    .debug_selector(move || if none { "needs-cli" } else { "sign-ins" }.into())
                    .mb(px(if compact { 4. } else { 12. }))
                    .text_color(ui::MUTED)
                    .child(description),
            )
            .children(sources.map(|(provider, state)| {
                let copied = self.copied.as_ref();
                let copied = copied.is_some_and(|(command, _)| *command == installer(provider));
                div()
                    .child(self.provider_row(provider, state, !none, compact, cx))
                    .when_some(
                        self.maintenance.as_ref().filter(|(p, _)| *p == provider),
                        |d, (_, manager)| d.child(div().mb(px(8.)).child(manager.clone())),
                    )
                    .when(none, |s| {
                        s.border_b_1()
                            .border_color(ui::BORDER)
                            .child(Self::install_command(provider, copied, compact, cx))
                    })
            }))
            .children(fallback)
            .child(
                div()
                    .mt(px(if compact { 12. } else { 23. }))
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
    use super::{Provider, State, Status, Subscriptions};
    use gpui::{Modifiers, MouseButton, TestAppContext};
    use std::sync::atomic::Ordering;

    #[gpui::test]
    fn managed_providers_skip_checks_and_setup_actions(cx: &mut TestAppContext) {
        let (accounts, w) = cx.add_window_view(|_, cx| {
            crate::initialize(cx);
            let mut view = Subscriptions::new(cx);
            view.in_settings = true;
            view.claude = State::Disabled("Example Corp has disabled Claude Code.".into());
            view.refresh(cx);
            view.checked(Provider::Codex, Status::SignedOut, cx);
            view
        });
        w.run_until_parked();
        accounts.read_with(w, |view, _| {
            assert_eq!(view.asked, [Provider::Codex]);
            assert_eq!(view.readiness(), super::Readiness::Unavailable);
        });
        assert!(w.debug_bounds("provider-Claude Code").is_some());
        assert!(w.debug_bounds("sign-in-Codex").is_some());
        for name in [
            "sign-in-Claude Code",
            "manage-cli-claude",
            "install-Claude Code",
            "claude-own-setup",
            "help-Claude Code",
        ] {
            assert!(w.debug_bounds(name).is_none(), "{name}");
        }
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_private_install_is_a_separate_choice_and_can_be_dismissed(cx: &mut TestAppContext) {
        let (_, w) = cx.add_window_view(|_, cx| {
            crate::initialize(cx);
            let mut subscriptions = Subscriptions::new(cx);
            subscriptions.claude = State::Ready(Status::Missing);
            subscriptions.codex = State::Ready(Status::Missing);
            subscriptions
        });
        w.run_until_parked();
        let click = |w: &mut gpui::VisualTestContext, selector: &'static str| {
            let bounds = w
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing {selector}"));
            w.simulate_click(bounds.center(), Modifiers::default());
            w.run_until_parked();
        };
        assert!(w.debug_bounds("confirm-cli").is_none());
        click(w, "manage-cli-claude");
        assert!(w.debug_bounds("confirm-cli").is_some());
        assert!(w.debug_bounds("cancel-cli-download").is_none());
        click(w, "dismiss-cli");
        assert!(w.debug_bounds("confirm-cli").is_none());
        click(w, "manage-cli-codex");
        click(w, "confirm-cli");
        assert!(w.debug_bounds("cancel-cli-download").is_some());
        click(w, "cancel-cli-download");
        assert!(w.debug_bounds("confirm-cli").is_none());
    }

    #[gpui::test]
    fn sign_in_is_explicit_and_cancel_does_not_affect_the_other_provider(cx: &mut TestAppContext) {
        let (accounts, cx) = cx.add_window_view(|_, cx| {
            crate::initialize(cx);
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
            crate::initialize(cx);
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
