use super::{Browser, Request, Shell, actions::Action};
use gpui::{Context, PromptLevel, Task, Window};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    sync::mpsc::SyncSender,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Serialize)]
pub(super) struct ApprovedOpen {
    id: String,
    reuse: bool,
}

pub(super) struct Pending {
    id: String,
    reply: SyncSender<Result<Value, String>>,
    _timeout: Task<()>,
}

impl Browser {
    pub(super) fn reply(&mut self, id: &str, result: Result<Value, String>) {
        if let Some(pending) = self.pending.take_if(|p| p.id == id) {
            let _ = pending.reply.try_send(result);
        }
    }

    pub(super) fn disconnected(&mut self, reason: &'static str) {
        self.commands = None;
        self.windows.clear();
        self.visuals.clear();
        if let Some(pending) = self.pending.take() {
            let _ = pending.reply.try_send(Err(reason.into()));
        }
    }
}

impl Shell {
    pub(in crate::shell) fn preview(
        &mut self,
        request: crate::shell::preview::Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let crate::shell::preview::Request {
            thread,
            action,
            reply,
        } = request;
        if let Err(reason) = super::agent_browser_access() {
            let _ = reply.try_send(Err(reason));
            return;
        }
        let (action, tab_id) = match Action::parse(action) {
            Ok(parsed) => parsed,
            Err(reason) => {
                let _ = reply.try_send(Err(reason.into()));
                return;
            }
        };
        #[cfg(target_os = "linux")]
        if !action.supported_on_linux() {
            let _ = reply.try_send(Err("This browser action is unavailable on Linux.".into()));
            return;
        }
        let chat = self
            .browser_chat(window, cx)
            .filter(|chat| chat.read(cx).id() == thread);
        if let Action::Open {
            url,
            reuse_existing_tab,
        } = action
        {
            if self.browser.opening
                || self.browser.pending.is_some()
                || !window.is_window_active()
                || chat.is_none()
            {
                let _ = reply.try_send(Err(
                    "Bring the requesting chat to the front and finish any open dialog.".into(),
                ));
                return;
            }
            let detail = format!(
                "{url}\n\nOpening this page does not share it. Choose Allow Agent in Globe Browser if you want to grant control."
            );
            let started = Instant::now();
            self.browser.opening = true;
            let answer = window.prompt(
                PromptLevel::Info,
                "Allow this agent to open a browser page?",
                Some(&detail),
                &["Cancel", "Open Page"],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                let accepted = crate::ui::prompt_choice(answer, cx).await == Some(1);
                let _ = this.update_in(cx, |s, w, cx| {
                    s.browser.opening = false;
                    if !accepted {
                        let _ = reply.try_send(Err("Opening this page was declined.".into()));
                        return;
                    }
                    let active = s.browser_chat(w, cx);
                    if started.elapsed() > Duration::from_secs(20)
                        || !w.is_window_active()
                        || active != chat
                        || active
                            .as_ref()
                            .is_none_or(|chat| chat.read(cx).id() != thread)
                    {
                        let _ = reply.try_send(Err(
                            "The request expired or the active chat changed.".into(),
                        ));
                        return;
                    }
                    let title = s
                        .focused_chat(w, cx)
                        .read(cx)
                        .summary()
                        .title
                        .chars()
                        .take(100)
                        .collect();
                    s.browser_query(
                        reply,
                        |id| Request::Open {
                            thread,
                            title,
                            url: Some(url),
                            approval: Some(ApprovedOpen {
                                id,
                                reuse: reuse_existing_tab.unwrap_or(true),
                            }),
                        },
                        w,
                        cx,
                    );
                });
            })
            .detach();
            return;
        }
        if self.browser.commands.is_none() || chat.is_none() {
            let result = match action {
                Action::Status => Ok(json!({"open": false, "granted": false})),
                Action::List => Ok(json!({"open": false, "granted": false, "tabs":[]})),
                _ => Err(
                    "Open the browser from the active local thread and choose Allow Agent.".into(),
                ),
            };
            let _ = reply.try_send(result);
            return;
        }
        self.browser_query(
            reply,
            |id| Request::Preview {
                id,
                thread,
                action,
                tab_id,
            },
            window,
            cx,
        );
    }

    pub(super) fn browser_query(
        &mut self,
        reply: SyncSender<Result<Value, String>>,
        make: impl FnOnce(String) -> Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.browser.pending.is_some() {
            let _ = reply.try_send(Err("A browser action is already in progress.".into()));
            return;
        }
        let id = Uuid::new_v4().to_string();
        if let Err(reason) = self.send_browser(make(id.clone()), window, cx) {
            let _ = reply.try_send(Err(reason.to_owned()));
            return;
        }
        let timeout_id = id.clone();
        let timeout = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(12))
                .await;
            let _ = this.update(cx, |shell, _| {
                shell.browser.reply(
                    &timeout_id,
                    Err("The browser did not respond in time.".into()),
                );
            });
        });
        self.browser.pending = Some(Pending {
            id,
            reply,
            _timeout: timeout,
        });
    }
}
