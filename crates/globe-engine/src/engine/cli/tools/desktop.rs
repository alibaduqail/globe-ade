use super::{DesktopAction, DesktopReply, Engine, Reply, ThreadHandle, Tools, Value, lock, mpsc};
use crate::engine::link::{Down, Up};
use serde_json::json;
use std::{
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
use uuid::Uuid;

impl Engine {
    pub fn answer_desktop_tool(&self, id: String, result: DesktopReply) {
        let result = match &result {
            Ok(value) if serde_json::to_vec(value).is_ok_and(|data| data.len() > 7 << 20) => {
                Err("This capture is too large to share.".into())
            }
            _ => result,
        };
        self.tell_engine(|| Up::DesktopReply { id, result });
    }
}

impl Tools {
    pub(super) fn preview_list(
        &self,
        thread: &str,
        status: &Value,
        cursor: usize,
        limit: usize,
    ) -> Value {
        let timestamp = jiff::Timestamp::now().to_string();
        let active = status["tabId"]
            .as_str()
            .and_then(|s| Uuid::try_parse(s).ok());
        let mut tabs = status["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|_| status["granted"] == true)
            .filter_map(|tab| {
                let id = Uuid::try_parse(tab["tabId"].as_str()?).ok()?;
                let shared = Some(id) == active && tab["shared"] == true && tab["active"] == true;
                let nav = match status["url"].as_str() {
                    Some(url) if shared && !url.is_empty() => json!({
                        "_tag":if status["loading"] == true { "Loading" } else { "Success" },
                        "url":url,"title":status["title"].as_str().unwrap_or_default()
                    }),
                    _ => json!({"_tag":"Idle"}),
                };
                Some(json!({
                    "threadId":thread,"tabId":id,"runtime":"desktop","navStatus":nav,
                    "canGoBack":shared && status["canGoBack"] == true,
                    "canGoForward":shared && status["canGoForward"] == true,
                    "updatedAt":timestamp
                }))
            })
            .skip(cursor);
        let sessions: Vec<_> = tabs.by_ref().take(limit).collect();
        let next = tabs.next().map(|_| cursor + sessions.len());
        json!({
            "sessions":sessions,"nextCursor":next,
            "serverEpoch":self.preview_epoch.get_or_init(Uuid::new_v4),
            "revision":self.preview_revision.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        })
    }

    pub(in crate::engine) fn answered(&self, id: &str, result: DesktopReply) {
        if let Some(reply) = lock(&self.requests).remove(id) {
            let _ = reply.try_send(result);
        }
    }

    pub(in crate::engine) fn disconnect(&self) {
        lock(&self.requests).clear();
    }
}

pub(super) const BROWSER: bool = cfg!(any(target_os = "macos", target_os = "linux"));

pub(super) fn browser(parent: &ThreadHandle, action: Value) -> Result<Reply, String> {
    if !BROWSER {
        return Err("The browser requires Linux or macOS.".into());
    }
    send(parent, DesktopAction::Browser(action))
}

pub(super) fn send(parent: &ThreadHandle, action: DesktopAction) -> Result<Reply, String> {
    dispatch(parent, action, Duration::from_secs(38), None)
}

pub(super) fn private(
    parent: &ThreadHandle,
    key: &str,
    peer: Option<&UnixStream>,
    action: DesktopAction,
    timeout: Duration,
) -> Result<Reply, String> {
    let peer = peer.ok_or("A live provider connection is required.")?;
    let turn = parent.read(|t| t.record().session.turns().len());
    let active = || {
        crate::engine::serve::there(peer)
            && parent.read(|t| t.permits_tools(key) && t.record().session.turns().len() == turn)
    };
    dispatch(parent, action, timeout, Some(&active))
}

pub(super) fn dispatch(
    parent: &ThreadHandle,
    action: DesktopAction,
    timeout: Duration,
    active: Option<&dyn Fn() -> bool>,
) -> Result<Reply, String> {
    let engine = &parent.engine;
    if lock(&engine.0.served).is_none() {
        return Err("Open Globe ADE on the desktop to continue.".into());
    }
    let limit = match &action {
        DesktopAction::HtmlPreview(_) => 7 << 20,
        // The transcript and optional draft are each bounded before JSON escaping.
        DesktopAction::PeerHandoff { .. } => 1 << 20,
        _ => 128 << 10,
    };
    if serde_json::to_vec(&action)
        .map_err(|e| e.to_string())?
        .len()
        > limit
    {
        return Err("That action is too large.".into());
    }
    let id = Uuid::new_v4().to_string();
    let (send, receive) = mpsc::sync_channel(1);
    let requests = &engine.0.tools.requests;
    {
        let mut pending = lock(requests);
        if pending.len() >= 8 {
            return Err("The desktop has too many pending requests.".into());
        }
        pending.insert(id.clone(), send);
    }
    engine.tell_linked(|| Down::DesktopTool {
        id: id.clone(),
        thread: parent.slot.id.clone(),
        action,
    });
    let deadline = Instant::now() + timeout;
    let reply = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break Err("The desktop request timed out.");
        }
        if active.is_some_and(|live| !live()) {
            break Err("This tool session ended.");
        }
        let wait = if active.is_some() {
            remaining.min(Duration::from_secs(1))
        } else {
            remaining
        };
        match receive.recv_timeout(wait) {
            Ok(_) if active.is_some_and(|live| !live()) => break Err("This tool session ended."),
            Ok(reply) => break Ok(reply),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err("The desktop is unavailable."),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        }
    };
    lock(requests).remove(&id);
    if active.is_some() && reply.is_err() {
        engine.tell_linked(|| Down::DesktopTool {
            id,
            thread: parent.slot.id.clone(),
            action: DesktopAction::Cancel,
        });
    }
    reply?.map(Reply::Tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_pages_show_navigation_only_for_the_active_grant() {
        let tools = Tools::default();
        let (shared, other) = (Uuid::new_v4(), Uuid::new_v4());
        let mut status = json!({
            "granted":true,"tabId":shared,"url":"https://example.test/","title":"Home",
            "canGoBack":true,"loading":true,
            "tabs":[
                {"tabId":shared,"active":true,"shared":true},
                {"tabId":other,"title":"private","url":"https://private.test/"}
            ]
        });
        let first = tools.preview_list("caller", &status, 0, 1);
        assert_eq!(first["nextCursor"], 1);
        assert_eq!(first["sessions"][0]["threadId"], "caller");
        assert_eq!(first["sessions"][0]["navStatus"]["_tag"], "Loading");
        assert_eq!(first["sessions"][0]["canGoBack"], true);
        let next = tools.preview_list("caller", &status, 1, 1);
        assert_eq!(next["serverEpoch"], first["serverEpoch"]);
        assert_eq!(
            next["revision"].as_u64(),
            Some(first["revision"].as_u64().unwrap() + 1)
        );
        assert!(next["nextCursor"].is_null());
        assert_eq!(next["sessions"][0]["navStatus"], json!({"_tag":"Idle"}));
        assert_eq!(next["sessions"][0]["canGoBack"], false);
        assert!(!next.to_string().contains("private"));
        status["granted"] = false.into();
        assert_eq!(
            tools.preview_list("caller", &status, 0, 10)["sessions"],
            json!([])
        );
    }
}
