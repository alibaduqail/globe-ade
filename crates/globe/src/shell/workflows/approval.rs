use super::Shell;
use globe_engine::engine::cli::workflows::Confirmation;
use gpui::{Context, PromptLevel, Window};
use serde_json::Value;
use std::time::{Duration, Instant};

impl Shell {
    fn requesting_chat_active(
        &self,
        request: &Confirmation,
        thread: &str,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        window.is_window_active()
            && self.spaces[self.active].project.root == request.project
            && self
                .chat_in_front(window, cx)
                .is_some_and(|chat| chat.read(cx).id() == thread)
    }

    pub(in crate::shell) fn confirm_action(
        &mut self,
        id: String,
        thread: String,
        request: Confirmation,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        if self.forge_prompt.is_some()
            || !self.requesting_chat_active(&request, &thread, window, cx)
        {
            reply(Err(
                "Bring the requesting chat to the front and finish any open confirmation.".into(),
            ));
            return;
        }
        self.forge_prompt = Some(id.clone());
        let title = format!("{}?", request.action);
        let details = format!(
            "Your agent requested this action in {}.\n\n{}",
            request.project.display(),
            request.details
        );
        let started = Instant::now();
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(&details),
            &["Cancel", &request.action],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let accepted = crate::ui::prompt_choice(answer, cx).await == Some(1);
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.forge_prompt.as_ref() != Some(&id) {
                    reply(Err("The request expired.".into()));
                    return;
                }
                shell.forge_prompt = None;
                if !accepted {
                    reply(Err("The action was declined.".into()));
                } else if started.elapsed() >= Duration::from_secs(300)
                    || !shell.requesting_chat_active(&request, &thread, window, cx)
                {
                    reply(Err("The request expired or the active chat changed.".into()));
                } else {
                    reply(serde_json::to_value(request).map_err(|e| e.to_string()));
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
    fn workflow_consent_requires_the_same_foreground_chat_and_one_live_prompt(
        cx: &mut TestAppContext,
    ) {
        let (shell, w) = setup(cx);
        w.simulate_input("Workflow request");
        for case in [
            "different project",
            "busy",
            "deny",
            "expire",
            "switch",
            "approve",
        ] {
            let (reply, answer) = sync_channel(1);
            let request = w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
                    let mut project = s.spaces[s.active].project.root.clone();
                    if case == "different project" {
                        project.push("other");
                    }
                    if case == "busy" {
                        s.forge_prompt = Some("earlier".into());
                    }
                    let request = Confirmation {
                        project,
                        action: "Start workflow".into(),
                        details: "Review v1".into(),
                    };
                    s.confirm_action(
                        case.into(),
                        thread,
                        request.clone(),
                        window,
                        cx,
                        move |result| {
                            let _ = reply.try_send(result);
                        },
                    );
                    if case == "expire" {
                        s.forge_prompt = None;
                    }
                    if case == "busy" {
                        assert_eq!(s.forge_prompt.take().as_deref(), Some("earlier"));
                    }
                    if case == "switch" {
                        s.new_thread(window, cx);
                    }
                    request
                })
            });
            if matches!(case, "different project" | "busy") {
                assert!(!w.has_pending_prompt());
            } else {
                assert!(w.has_pending_prompt());
                assert!(answer.try_recv().is_err());
                w.simulate_prompt_answer(if case == "deny" {
                    "Cancel"
                } else {
                    "Start workflow"
                });
                w.run_until_parked();
            }
            let result = answer.try_recv().unwrap();
            if case == "approve" {
                let yes = result.unwrap();
                assert!(request.accepts(&yes));
                assert!(
                    !Confirmation {
                        details: "Review v2".into(),
                        ..request
                    }
                    .accepts(&yes)
                );
            } else {
                assert!(result.is_err());
            }
        }
    }
}
