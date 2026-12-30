use super::Shell;
use globe_engine::engine::cli::forge::Confirmation;
use gpui::{Context, PromptLevel, Window};
use serde_json::Value;
use std::time::{Duration, Instant};

impl Shell {
    fn forge_chat_active(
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

    pub(super) fn confirm_forge(
        &mut self,
        id: String,
        thread: String,
        request: Confirmation,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        if self.forge_prompt.is_some() || !self.forge_chat_active(&request, &thread, window, cx) {
            reply(Err(
                "Bring the requesting chat to the front and finish any open confirmation.".into(),
            ));
            return;
        }
        self.forge_prompt = Some(id.clone());
        let (title, commit) = match &request.head {
            Some(head) => (
                format!("{} on GitHub?", request.action),
                format!("\nCommit  {head}"),
            ),
            None => (format!("{}?", request.action), String::new()),
        };
        let details = format!(
            "Your agent is requesting this action as @{} on {}.{commit}\n\n{}",
            request.viewer, request.destination, request.details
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
                    || !shell.forge_chat_active(&request, &thread, window, cx)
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
    use crate::shell::tests::setup;
    use globe_engine::engine::cli::forge::Confirmation;
    use gpui::TestAppContext;
    use std::sync::mpsc::sync_channel;

    #[gpui::test]
    fn a_forge_decision_names_one_project_chat_and_reviewed_commit(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        w.simulate_input("Keep this chat");
        for case in [
            "other project",
            "cancel",
            "expired",
            "changed chat",
            "allow",
            "issue",
        ] {
            let (reply, answer) = sync_channel(1);
            let request = w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
                    let mut project = s.spaces[s.active].project.root.clone();
                    if case == "other project" {
                        project.push("other");
                    }
                    let issue = case == "issue";
                    let request = Confirmation {
                        project,
                        action: if issue { "Post comment" } else { "Merge" }.into(),
                        destination: if issue {
                            "gitlab.com/globe/demo #7"
                        } else {
                            "globe/demo #7"
                        }
                        .into(),
                        viewer: "octocat".into(),
                        head: (!issue).then(|| "a".repeat(40)),
                        details: if issue {
                            "Fixed in the latest version"
                        } else {
                            "Squash changes"
                        }
                        .into(),
                    };
                    s.confirm_forge(
                        case.into(),
                        thread,
                        request.clone(),
                        window,
                        cx,
                        move |result| {
                            let _ = reply.try_send(result);
                        },
                    );
                    if case == "expired" {
                        s.forge_prompt = None;
                    }
                    if case == "changed chat" {
                        s.new_thread(window, cx);
                    }
                    request
                })
            });
            if case == "other project" {
                assert!(!w.has_pending_prompt());
            } else {
                assert!(w.has_pending_prompt());
                assert!(answer.try_recv().is_err());
                w.simulate_prompt_answer(if case == "cancel" {
                    "Cancel"
                } else {
                    &request.action
                });
                w.run_until_parked();
            }
            let result = answer.try_recv().unwrap();
            if matches!(case, "allow" | "issue") {
                let consent = result.unwrap();
                assert!(request.accepts(&consent));
                let other_action = Confirmation {
                    action: "Reopen".into(),
                    ..request.clone()
                };
                assert!(!other_action.accepts(&consent));
                let changed = Confirmation {
                    details: "A different comment".into(),
                    ..request.clone()
                };
                assert!(!changed.accepts(&consent));
                let stale = Confirmation {
                    head: Some("b".repeat(40)),
                    ..request
                };
                assert!(!stale.accepts(&consent));
            } else {
                assert!(result.is_err());
            }
        }
    }
}
