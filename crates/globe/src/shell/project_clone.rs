use super::Shell;
use globe_core::readable::visible;
use globe_engine::engine::space_id;
use gpui::{App, Context, PromptLevel, Window};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(super) struct Review {
    pub project: String,
    pub source: String,
    pub destination: String,
}

impl Review {
    fn current(&self, shell: &Shell, thread: &str, window: &Window, cx: &App) -> bool {
        window.is_window_active()
            && shell.welcome.is_none()
            && shell.profile.is_none()
            && shell.panel.is_none()
            && !shell.unread.holds_the_only_copy()
            && self.project == space_id(&shell.spaces[shell.active].project.root)
            && shell
                .chat_in_front(window, cx)
                .is_some_and(|chat| chat.read(cx).id() == thread)
    }
}

impl Shell {
    pub(super) fn confirm_clone(
        &mut self,
        id: String,
        thread: String,
        request: Review,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        if self.forge_prompt.is_some() || !request.current(self, &thread, window, cx) {
            return reply(Err(
                "Bring the requesting chat to the front and finish any open review.".into(),
            ));
        }
        let summary = self.focused_chat(window, cx).read(cx).summary();
        let details = format!(
            "Requested by {} · {}\n\nSource\n{}\n\nDestination\n{}\n\nOrbit will create missing folders and download the files without running setup scripts. Register the checkout separately to open it as a project.",
            summary.model.provider.name(),
            visible(&summary.title).replace(['\n', '\t'], " "),
            request.source,
            request.destination
        );
        self.forge_prompt = Some(id.clone());
        let started = Instant::now();
        let answer = window.prompt(
            PromptLevel::Warning,
            "Clone repository?",
            Some(&details),
            &["Cancel", "Clone"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let accepted = crate::ui::prompt_choice(answer, cx).await == Some(1);
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.forge_prompt.as_ref() != Some(&id) {
                    return reply(Err("The clone request expired.".into()));
                }
                shell.forge_prompt = None;
                if !accepted {
                    return reply(Err("The clone was declined.".into()));
                }
                if started.elapsed() >= Duration::from_secs(300) || !request.current(shell, &thread, window, cx) {
                    return reply(Err("The clone request expired or the active chat changed.".into()));
                }
                reply(Ok(json!({"project":request.project,"source":request.source,"destination":request.destination})));
            });
        }).detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::setup;
    use gpui::TestAppContext;
    use std::sync::mpsc::sync_channel;

    #[gpui::test]
    fn only_the_requesting_chat_can_confirm_the_exact_clone_without_registering_it(
        cx: &mut TestAppContext,
    ) {
        let (shell, w) = setup(cx);
        w.simulate_input("Preserve my draft");
        let count = w.read(|cx| shell.read(cx).spaces.len());
        for case in [
            "wrong project",
            "wrong thread",
            "cancel",
            "expired",
            "changed chat",
            "clone",
        ] {
            let (send, receive) = sync_channel(1);
            let project = w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    let project = space_id(&s.spaces[s.active].project.root);
                    let thread = if case == "wrong thread" {
                        "other".into()
                    } else {
                        s.focused_chat(window, cx).read(cx).id().to_owned()
                    };
                    let review = Review {
                        project: if case == "wrong project" {
                            "other".into()
                        } else {
                            project.clone()
                        },
                        source: "https://example.invalid/team/site.git".into(),
                        destination: "/tmp/new project".into(),
                    };
                    s.confirm_clone(case.into(), thread, review, window, cx, move |answer| {
                        send.try_send(answer).unwrap();
                    });
                    if case == "expired" {
                        s.forge_prompt = None;
                    }
                    if case == "changed chat" {
                        s.new_thread(window, cx);
                    }
                    project
                })
            });
            if case.starts_with("wrong") {
                assert!(!w.has_pending_prompt());
            } else {
                assert!(w.has_pending_prompt(), "{case}");
                assert!(receive.try_recv().is_err());
                w.simulate_prompt_answer(if case == "cancel" { "Cancel" } else { "Clone" });
                w.run_until_parked();
            }
            let answer = receive.try_recv().unwrap();
            if case == "clone" {
                assert_eq!(
                    answer.unwrap(),
                    json!({"project":project,"source":"https://example.invalid/team/site.git","destination":"/tmp/new project"})
                );
            } else {
                assert!(answer.is_err(), "{case}");
            }
            assert_eq!(w.read(|cx| shell.read(cx).spaces.len()), count);
        }
    }
}
