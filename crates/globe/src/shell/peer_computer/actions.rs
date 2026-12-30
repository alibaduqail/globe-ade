//! Build each operation from what the person reviewed. The phone protocol has
//! three permission values. The two desktop-only modes travel as extra detail
//! and must never be selected by writing different settings back.

use super::{
    Conversation, PeerComputer, allowed,
    link::{Command, Seen},
};
use crate::{accounts::Provider, chat::permissions, press::Subject};
use globe_core::{policy, readable::visible, runtime::Permissions};
use globe_protocol::{
    self as wire, Answer, Ask, DesktopMode, MessageId, Op, RequestId, Settings, State, TurnId,
    limits::PROMPT_BYTES,
};
use gpui::{App, Context, SharedString, Window};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) const TEXT_LIMIT: &str = "Send up to 200 KiB of text without null characters.";

pub(super) fn invalid_text(text: &str) -> bool {
    text.len() > PROMPT_BYTES || text.contains('\0')
}

impl Subject for Seen {}

#[derive(Clone, Hash, PartialEq, Eq)]
pub(super) enum Action {
    Send(SharedString),
    Stop(TurnId),
    Answer(RequestId, bool),
}

impl Subject for Action {}

pub(super) struct Pending {
    pub id: MessageId,
    pub action: Action,
}

pub(super) enum Review {
    Changes(Box<super::changes::Browser>),
    Send(SharedString),
    Permission {
        since: Rc<Cell<Option<Instant>>>,
        repeated: Rc<Cell<bool>>,
    },
    Discard,
}

pub(super) enum Request {
    Permission { id: RequestId, text: String },
    Elsewhere(&'static str),
}

/// Keep the complete input or no approval controls at all. A shortened tool
/// call in the conversation is never what a button approves.
fn request(open: &[wire::OpenRequest]) -> Option<Request> {
    let [one] = open else {
        return (!open.is_empty()).then_some(Request::Elsewhere(
            "Review these requests on the other computer.",
        ));
    };
    if !matches!(one.ask, Ask::Permission { .. }) {
        return Some(Request::Elsewhere(
            "Answer the agent’s questions on the other computer.",
        ));
    }
    let mut bytes = [0u8; 4096];
    let mut rest = bytes.as_mut_slice();
    if serde_json::to_writer_pretty(&mut rest, &one.ask).is_err() {
        return Some(Request::Elsewhere(
            "This request is long. Review it on the other computer.",
        ));
    }
    let left = rest.len();
    let text = std::str::from_utf8(bytes.get(..bytes.len() - left)?).ok()?;
    if visible(text) != text {
        return Some(Request::Elsewhere(
            "This request contains hidden characters. Review it on the other computer.",
        ));
    }
    Some(Request::Permission {
        id: one.id.clone(),
        text: text.to_owned(),
    })
}

fn mode(value: wire::Permissions, detail: Option<DesktopMode>) -> Option<Permissions> {
    use wire::Permissions as Value;
    Some(match (value, detail) {
        (Value::Manual, None) => Permissions::Manual,
        (Value::Manual, Some(DesktopMode::Edits)) => Permissions::Edits,
        (Value::Manual, Some(DesktopMode::Plan)) => Permissions::Plan,
        (Value::Auto, None) => Permissions::Auto,
        (Value::Bypass, None) => Permissions::Bypass,
        _ => return None,
    })
}

pub(super) struct Controls {
    pub state: State,
    pub settings: Settings,
    pub request: Option<Request>,
    pub queued: usize,
    pub paused: bool,
    pub error: Option<String>,
    pub lost: bool,
    pub grants: bool,
    next: Option<Permissions>,
    running: Option<Permissions>,
}

impl From<wire::Status> for Controls {
    fn from(status: wire::Status) -> Self {
        let next = mode(status.settings.permissions, status.desktop_mode);
        let running = match status.running_permissions {
            Some(value) => mode(value, status.running_desktop_mode),
            None if status.running_desktop_mode.is_none() => next,
            None => None,
        };
        Self {
            state: status.state,
            settings: status.settings,
            request: request(&status.requests),
            queued: status.queue.prompts.len(),
            paused: status.queue.paused,
            error: status.error,
            lost: status.lost_session.is_some(),
            grants: status.allowed_for_session,
            next,
            running,
        }
    }
}

impl Controls {
    pub fn label(&self) -> String {
        let model = &self.settings.model;
        let mut parts = vec![model.provider.as_str()];
        if let Some(id) = &model.id {
            parts.push(id.as_str());
        } else {
            parts.push("Agent’s configured model");
        }
        if let Some(backend) = &model.backend {
            parts.push(backend.as_str());
        }
        if let Some(effort) = &self.settings.effort {
            parts.push(effort.as_str());
        }
        parts.push(self.next.map_or("Unknown permissions", permissions::name));
        if self.running != self.next {
            parts.push("Running with");
            parts.push(
                self.running
                    .map_or("Unknown permissions", permissions::name),
            );
        }
        visible(&parts.join(" · ")).into_owned()
    }

    /// An unknown provider cannot be checked against a managed driver list.
    /// Stop is still available, including when a setting blocks another send.
    pub fn access(&self, approval: bool) -> Result<&'static str, &'static str> {
        let provider = match self.settings.model.provider.as_str() {
            "claude" => Provider::Claude,
            "codex" => Provider::Codex,
            _ => return Err("Use the other computer for this provider."),
        };
        let selected = if approval { self.running } else { self.next };
        let Some(mode) = selected else {
            return Err("Review the permissions on the other computer.");
        };
        let policy = policy::current();
        if !allowed()
            || policy.check_mode(mode).is_err()
            || !provider.driver().is_some_and(|d| policy.driver(d).is_ok())
        {
            return Err("Managed policy on this computer prevents this action.");
        }
        if self.grants {
            return Err("This agent has session permissions. Continue on the other computer.");
        }
        if approval {
            if !matches!(self.state, State::Waiting) || mode == Permissions::Plan {
                return Err("Review the plan or request on the other computer.");
            }
        } else if self.lost {
            return Err("The previous session is unavailable. Resume on the other computer.");
        } else if self.request.is_some() || matches!(self.state, State::Waiting) {
            return Err("Answer the open request before sending a follow-up.");
        } else if matches!(self.state, State::Preparing { .. } | State::Stopping) {
            return Err("Wait for this thread to finish changing.");
        } else if self.paused {
            return Err("Resume the queue on the other computer first.");
        }
        Ok(permissions::detail(mode, provider))
    }
}

impl Conversation {
    pub fn stop_target(&self) -> Option<&TurnId> {
        let status = self.controls.as_ref()?;
        if !matches!(status.state, State::Running | State::Waiting) {
            return None;
        }
        self.transcript
            .as_ref()?
            .running()
            .filter(|turn| self.stopped.as_ref() != Some(turn))
    }

    pub fn send_reason(&self, cx: &App) -> Option<&'static str> {
        let text = self.draft.read(cx).value();
        if self.pending.is_some() {
            return Some("Waiting for the other computer.");
        }
        if invalid_text(&text) {
            return Some(TEXT_LIMIT);
        }
        if text.trim().is_empty() {
            return Some("Write a follow-up.");
        }
        let Some(controls) = &self.controls else {
            return Some("Waiting for the thread.");
        };
        controls.access(false).err()
    }

    fn operation(&self, action: &Action, window: &Window, cx: &App) -> Option<Op> {
        if self.pending.is_some() || self.transcript.is_none() || !allowed() {
            return None;
        }
        let controls = self.controls.as_ref()?;
        let thread = self.id.clone();
        match action {
            Action::Send(text) => {
                let Review::Send(reviewed) = self.review.as_ref()? else {
                    return None;
                };
                if text != reviewed
                    || *text != self.draft.read(cx).value()
                    || self.send_reason(cx).is_some()
                {
                    return None;
                }
                let settings = controls.settings.clone();
                Some(Op::SendPrompt {
                    thread,
                    text: text.to_string(),
                    seen: settings.clone(),
                    settings,
                })
            }
            Action::Stop(turn) if self.stop_target() == Some(turn) => Some(Op::Stop {
                thread,
                turn: turn.clone(),
            }),
            Action::Answer(request, allow) => {
                let Review::Permission { since, repeated } = self.review.as_ref()? else {
                    return None;
                };
                let Request::Permission { id, .. } = controls.request.as_ref()? else {
                    return None;
                };
                let now = cx.background_executor().now();
                let settled = since.get().is_some_and(|at| {
                    now.saturating_duration_since(at) >= Duration::from_millis(500)
                });
                if id != request
                    || self.answered.as_ref() == Some(id)
                    || controls.access(true).is_err()
                    || !settled
                    || repeated.replace(false)
                    || !window.is_window_active()
                {
                    return None;
                }
                let answer = if *allow {
                    Answer::Allow
                } else {
                    Answer::Deny { message: None }
                };
                Some(Op::Answer {
                    thread,
                    request: id.clone(),
                    answer,
                })
            }
            _ => None,
        }
    }
}

impl PeerComputer {
    pub(super) fn act(
        &mut self,
        (seen, action): &(Seen, Action),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = self.link.as_ref().filter(|link| link.live()) else {
            return self.disconnected(cx);
        };
        if matches!(action, Action::Answer(..)) && !self.focus.contains_focused(window, cx) {
            return;
        }
        let Some(thread) = self.thread.as_mut().filter(|thread| thread.seen == *seen) else {
            return;
        };
        let Some(op) = thread.operation(action, window, cx) else {
            if matches!(action, Action::Answer(..)) && thread.pending.is_none() {
                thread.notice =
                    Some("Keep the whole request in view for a moment before answering.");
                cx.notify();
            }
            return;
        };
        let id = globe_client::new_id();
        let command = Command::Change {
            seen: *seen,
            id: id.clone(),
            op: Box::new(op),
        };
        if link.commands.try_send(command).is_err() {
            return self.disconnected(cx);
        }
        thread.pending = Some(Pending {
            id,
            action: action.clone(),
        });
        thread.review = None;
        thread.notice = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }
}
