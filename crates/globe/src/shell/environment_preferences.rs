use super::{Shell, project_save::Change};
use crate::spaces::ThreadEnvMode;
use globe_core::readable::visible;
use globe_engine::engine::{
    cli::environment::{Action, Mode},
    space_id,
};
use gpui::{App, AppContext, Context, PromptLevel, Window};
use serde_json::Value;
use std::time::{Duration, Instant};

impl From<Mode> for ThreadEnvMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Local => Self::Local,
            Mode::Worktree => Self::Worktree,
        }
    }
}

impl Shell {
    pub(super) fn environment_preferences_tool(
        &mut self,
        id: String,
        thread: String,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.engine.clone();
        self.review_environment_preference(id.clone(), thread, action, window, cx, move |result| {
            engine.answer_desktop_tool(id, result);
        });
    }

    fn review_environment_preference(
        &mut self,
        id: String,
        thread: String,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        let (project, details) = match &action {
            Action::RefreshName => {
                let archive = self.engine.archive();
                cx.spawn(async move |_, cx| {
                    let result = cx
                        .background_spawn(async move {
                            let archive =
                                archive.ok_or("The Globe host profile is unavailable.")?;
                            globe_host::service::refresh_environment_name(archive.root())
                        })
                        .await;
                    reply(result.map(|()| Value::Null));
                })
                .detach();
                return;
            }
            Action::Name { project, name } => {
                let change = match name {
                    Some(label) => format!("Set the public name of this environment to “{}”?", visible(label)),
                    None => "Restore the default environment name? Direct shares will show Globe ADE and phone access will use this computer’s name.".into(),
                };
                (
                    project.clone(),
                    format!(
                        "{change}\n\nConnected clients can see this name. Reconnect them and restart any active phone access to refresh it."
                    ),
                )
            }
            Action::Workspace(review) => {
                let choice = match review.after {
                    Some(Mode::Local) => "Use the project folder for new Git threads?",
                    Some(Mode::Worktree) => "Create a worktree for each new Git thread?",
                    None => "Use each project’s t3.json or Globe’s default for new Git threads?",
                };
                (
                    review.owner.project.clone(),
                    format!(
                        "{choice}\n\nThis applies across this environment. Project overrides and existing conversations keep their workspace."
                    ),
                )
            }
        };
        let current = move |shell: &Shell, window: &Window, cx: &App, action: &Action| {
            window.is_window_active()
                && shell.welcome.is_none()
                && shell.importing.is_none()
                && shell.profile.is_none()
                && shell.panel.is_none()
                && shell.server_view().is_none()
                && shell.question.is_none()
                && !shell.overlaid()
                && shell.project_change.is_none()
                && !shell.unread.holds_the_only_copy()
                && project == space_id(&shell.spaces[shell.active].project.root)
                && shell
                    .chat_in_front(window, cx)
                    .is_some_and(|chat| chat.read(cx).id() == thread)
                && !matches!(action, Action::Workspace(review) if review.owner.thread != thread || review.before.map(Into::into) != shell.environment_workspace)
        };
        if self.forge_prompt.is_some() || !current(self, window, cx, &action) {
            return reply(Err("Bring the requesting chat to the front and check the current environment preferences.".into()));
        }
        let summary = self.focused_chat(window, cx).read(cx).summary();
        let details = format!(
            "Requested by {} in {} · {}\n\n{details}",
            summary.model.provider.name(),
            visible(&self.spaces[self.active].project.name()).replace(['\n', '\t'], " "),
            visible(&summary.title).replace(['\n', '\t'], " "),
        );
        self.forge_prompt = Some(id.clone());
        let started = Instant::now();
        let answer = window.prompt(
            PromptLevel::Warning,
            "Change an environment preference?",
            Some(&details),
            &["Cancel", "Save change"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let accepted = crate::ui::prompt_choice(answer, cx).await == Some(1);
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.forge_prompt.as_ref() != Some(&id) {
                    return reply(Err("The environment review expired.".into()));
                }
                shell.forge_prompt = None;
                if !accepted {
                    return reply(Err("The preference change was declined.".into()));
                }
                if started.elapsed() >= Duration::from_secs(270)
                    || !current(shell, window, cx, &action)
                {
                    return reply(Err(
                        "The review expired or the active chat or preference changed.".into(),
                    ));
                }
                if let Action::Workspace(review) = action {
                    shell.save_project_change(
                        Change::Workspace(review),
                        window,
                        cx,
                        move |result| {
                            reply(result.map(|()| Value::Bool(true)));
                        },
                    );
                } else {
                    reply(Ok(Value::Bool(true)));
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::setup;
    use gpui::TestAppContext;
    use std::sync::mpsc::sync_channel;

    #[gpui::test]
    fn environment_preferences_need_consent_in_the_requesting_chat(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        w.simulate_input("Keep this draft");
        for case in [
            "wrong project",
            "wrong thread",
            "cancel",
            "expired",
            "changed chat",
            "save",
        ] {
            let (sender, receiver) = sync_channel(1);
            w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    let thread = if case == "wrong thread" {
                        "other".into()
                    } else {
                        s.focused_chat(window, cx).read(cx).id().to_owned()
                    };
                    let project = if case == "wrong project" {
                        "other".into()
                    } else {
                        space_id(&s.spaces[s.active].project.root)
                    };
                    let request = Action::Name {
                        project,
                        name: Some("Design desk".into()),
                    };
                    s.review_environment_preference(
                        case.into(),
                        thread,
                        request,
                        window,
                        cx,
                        move |result| {
                            sender.try_send(result).unwrap();
                        },
                    );
                    if case == "expired" {
                        s.forge_prompt = None;
                    } else if case == "changed chat" {
                        s.new_thread(window, cx);
                    }
                })
            });
            if case.starts_with("wrong") {
                assert!(!w.has_pending_prompt());
            } else {
                assert!(w.has_pending_prompt(), "{case}");
                assert!(receiver.try_recv().is_err());
                w.simulate_prompt_answer(if case == "cancel" {
                    "Cancel"
                } else {
                    "Save change"
                });
                w.run_until_parked();
            }
            let result = receiver.try_recv().unwrap();
            assert_eq!(result.is_ok(), case == "save", "{case} {result:?}");
        }
    }
}
