//! A request scoped to a running agent by the native host. WebKit grants control separately.
use globe_engine::engine::cli::DesktopAction;
use gpui::AppContext;
use serde_json::Value;
use std::sync::mpsc::SyncSender;

pub(super) struct Request {
    pub thread: String,
    pub action: Value,
    pub reply: SyncSender<Result<Value, String>>,
}

impl super::Shell {
    pub(super) fn request_preview(
        &mut self,
        id: String,
        thread: String,
        action: DesktopAction,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        match action {
            DesktopAction::Browser(action) => self.preview(
                Request {
                    thread,
                    action,
                    reply,
                },
                window,
                cx,
            ),
            DesktopAction::HtmlPreview(preview) => {
                self.preview_html(thread, preview, reply, window, cx)
            }
            _ => {
                self.engine
                    .answer_desktop_tool(id, Err("Unsupported preview.".into()));
                return;
            }
        }
        let engine = self.engine.clone();
        cx.background_spawn(async move {
            let result = answer
                .recv_timeout(std::time::Duration::from_secs(35))
                .unwrap_or_else(|_| Err("The preview closed or stopped responding.".into()));
            engine.answer_desktop_tool(id, result);
        })
        .detach();
    }
}
