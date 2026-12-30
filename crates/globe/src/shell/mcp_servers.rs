use super::Shell;
use globe_core::readable::visible;
use globe_engine::engine::{cli::mcp_servers::Action, space_id};
use gpui::{App, Context, PromptLevel, Window};
use serde_json::Value;
use std::time::{Duration, Instant};

pub(super) enum Review {
    Settings(Action),
    Peer(Action),
}

impl Shell {
    pub(super) fn mcp_chat_in_front(
        &self,
        project: &str,
        thread: &str,
        window: &Window,
        cx: &App,
    ) -> bool {
        window.is_window_active()
            && self.welcome.is_none()
            && self.profile.is_none()
            && self.panel.is_none()
            && self.server_view().is_none()
            && self.question.is_none()
            && !self.overlaid()
            && !self.unread.holds_the_only_copy()
            && project == space_id(&self.spaces[self.active].project.root)
            && self
                .chat_in_front(window, cx)
                .is_some_and(|chat| chat.read(cx).id() == thread)
    }

    pub(super) fn mcp_servers_tool(
        &mut self,
        id: String,
        thread: String,
        request: Review,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.engine.clone();
        self.review_mcp_server(id.clone(), thread, request, window, cx, move |result| {
            engine.answer_desktop_tool(id, result);
        });
    }

    fn review_mcp_server(
        &mut self,
        id: String,
        thread: String,
        request: Review,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        let is_peer = matches!(request, Review::Peer(_));
        let (request, button, warning) = match request {
            Review::Settings(action) => (
                action,
                "Save change",
                "\n\nOnly save servers you trust. In future sessions commands run as you, and servers can receive the listed credentials. Saving does not start a server.",
            ),
            Review::Peer(action) => (action, "Confirm", ""),
        };
        let current = move |shell: &Shell, w: &Window, cx: &App| {
            shell.mcp_chat_in_front(&request.project, &thread, w, cx)
        };
        if self.forge_prompt.is_some() || !current(self, window, cx) {
            return reply(Err(
                "Bring the requesting chat to the front and finish any open review.".into(),
            ));
        }
        let project = &self.spaces[self.active].project;
        let summary = self.focused_chat(window, cx).read(cx).summary();
        let details = format!(
            "Requested by {} in {} · {}\n\n{}{warning}",
            summary.model.provider.name(),
            visible(&project.name()).replace(['\n', '\t'], " "),
            visible(&summary.title).replace(['\n', '\t'], " "),
            visible(&request.details),
        );
        let started = Instant::now();
        self.forge_prompt = Some(id.clone());
        let answer = window.prompt(
            PromptLevel::Warning,
            &request.title,
            Some(&details),
            &["Cancel", button],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let accepted = crate::ui::prompt_choice(answer, cx).await == Some(1);
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.forge_prompt.as_ref() != Some(&id) {
                    return reply(Err("The MCP server review expired.".into()));
                }
                shell.forge_prompt = None;
                if !accepted {
                    return reply(if is_peer {
                        Ok(Value::Bool(false))
                    } else {
                        Err("The MCP server change was declined.".into())
                    });
                }
                if started.elapsed() >= Duration::from_secs(300) || !current(shell, window, cx) {
                    return reply(Err("The review expired or the active chat changed.".into()));
                }
                reply(Ok(Value::Bool(true)));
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
    fn mcp_server_review_requires_a_live_prompt_in_the_requesting_chat(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        w.simulate_input("Keep this draft");
        for case in [
            "wrong thread",
            "wrong project",
            "cancel",
            "expired",
            "changed chat",
            "save",
            "peer cancel",
            "peer confirm",
        ] {
            let (send, receive) = sync_channel(1);
            w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    let project = space_id(&s.spaces[s.active].project.root);
                    let thread = if case == "wrong thread" {
                        "other".into()
                    } else {
                        s.focused_chat(window, cx).read(cx).id().to_owned()
                    };
                    let review = Action {
                        project: if case == "wrong project" {
                            "other".into()
                        } else {
                            project
                        },
                        title: "Add MCP server “docs”?".into(),
                        details: "All projects. HTTP server at https://example.test".into(),
                    };
                    s.review_mcp_server(
                        case.into(),
                        thread,
                        if case.starts_with("peer") {
                            Review::Peer(review)
                        } else {
                            Review::Settings(review)
                        },
                        window,
                        cx,
                        move |answer| {
                            send.try_send(answer).unwrap();
                        },
                    );
                    if case == "expired" {
                        s.forge_prompt = None;
                    }
                    if case == "changed chat" {
                        s.new_thread(window, cx);
                    }
                })
            });
            if case.starts_with("wrong") {
                assert!(!w.has_pending_prompt());
            } else {
                assert!(w.has_pending_prompt());
                assert!(receive.try_recv().is_err());
                w.simulate_prompt_answer(if case.ends_with("cancel") {
                    "Cancel"
                } else if case == "peer confirm" {
                    "Confirm"
                } else {
                    "Save change"
                });
                w.run_until_parked();
            }
            let reply = receive.try_recv().unwrap();
            if case == "save" || case == "peer confirm" {
                assert_eq!(reply.unwrap(), Value::Bool(true));
            } else if case == "peer cancel" {
                assert_eq!(reply.unwrap(), Value::Bool(false));
            } else {
                assert!(reply.is_err());
            }
        }
    }
}
