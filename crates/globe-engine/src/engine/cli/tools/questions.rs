//! Only the displayed question can be relayed. Provider IDs and raw tool input
//! stay in the host, just as they do for a paired client.
#[cfg(test)]
mod tests;

use super::{Reply, Thread, ThreadHandle, independent, is_plan};
use crate::{
    engine::serve,
    models::Catalog,
    thread::{
        Reply as Answer, State,
        questions::{self, Choice},
    },
};
use globe_core::{
    portable::shareable_text,
    session::{self, Ask, Question},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, os::unix::net::UnixStream};

const MISSING: &str = "No such pending question in this session.";
const INVALID: &str = "Provide one valid answer for each question ID.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    List,
    Read,
    Respond,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    action: Action,
    environment_id: Option<String>,
    thread_id: Option<String>,
    request_id: Option<String>,
    answers: Option<HashMap<String, Choice>>,
}

fn visible(thread: &Thread) -> bool {
    thread.open() && !thread.session_lost() && thread.record().board_agent().is_none()
}

fn current_mode(thread: &Thread, catalog: &Catalog) -> bool {
    let r = thread.record();
    thread.agent_modes() == Some((r.permissions, r.interaction))
        && globe_core::policy::current()
            .check_mode(r.permissions)
            .is_ok()
        && catalog.check_policy(thread.choice()).is_ok()
        && catalog.check_policy(thread.active_choice()).is_ok()
}

fn public_text(text: &str) -> bool {
    shareable_text(text)
        && !text.split(|c: char| !c.is_alphanumeric()).any(|word| {
            ["passphrase", "passcode", "token", "otp", "totp"]
                .iter()
                .any(|marker| word.eq_ignore_ascii_case(marker))
        })
}

fn public(q: &Question) -> bool {
    let optional = |v: &Option<String>| {
        v.as_deref()
            .is_none_or(|s| s.trim().is_empty() || public_text(s))
    };
    public_text(&q.text)
        && optional(&q.header)
        && q.options
            .iter()
            .all(|option| public_text(&option.label) && optional(&option.description))
}

fn private_input(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(name, value)| {
            let key = name.to_ascii_lowercase().replace(['-', '_'], "");
            (matches!(
                key.as_str(),
                "issecret" | "secret" | "sensitive" | "issensitive" | "masked"
            ) && value != false)
                || (matches!(key.as_str(), "type" | "format")
                    && value
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case("password")))
                || private_input(value)
        }),
        Value::Array(items) => items.iter().any(private_input),
        _ => false,
    }
}

fn pending(thread: &Thread) -> Option<(String, &session::Request, &[Question])> {
    if thread.state() != State::Waiting
        || !thread.supervised()
        || thread.active_choice() != thread.choice()
    {
        return None;
    }
    let turn = questions::running(thread)?;
    let (request, later) = thread.record().session.requests().split_first()?;
    if later.iter().any(|next| next.id == request.id) {
        return None;
    }
    let Ask::Question { questions, input } = &request.ask else {
        return None;
    };
    if !questions::supported(questions) || !questions.iter().all(public) || private_input(input) {
        return None;
    }
    let run = thread.record().run_id(turn);
    Some((
        questions::question(&run, &request.id, request.opened_at),
        request,
        questions,
    ))
}

fn caller(thread: &Thread, key: &str, catalog: &Catalog) -> bool {
    visible(thread)
        && thread.has_tool_session(key)
        && thread.record().session.turn_open()
        && current_mode(thread, catalog)
}

fn owner<'a>(
    parent: &'a ThreadHandle,
    target: &Thread,
) -> Result<std::sync::MutexGuard<'a, crate::engine::Inner>, &'static str> {
    if !target.shares_history()
        || (target.record().delegated_by() != Some(parent.id())
            && independent::owned(parent, target, false).is_none())
    {
        return Err(MISSING);
    }
    // Never wait for a second thread lock. Retain the caller's authority
    // through validation and enqueueing the answer.
    let guard = parent.slot.inner.try_lock().map_err(|_| MISSING)?;
    if guard.closed || !guard.thread.shares_history() {
        return Err(MISSING);
    }
    Ok(guard)
}

pub(super) fn pending_ids(parent: &ThreadHandle, key: &str, thread: &Thread) -> Vec<String> {
    if !visible(thread) || thread.state() != State::Waiting {
        return Vec::new();
    }
    let Ok(actor) = owner(parent, thread) else {
        return Vec::new();
    };
    let catalog = parent.engine.catalog();
    if actor.thread.state() != State::Running
        || !caller(&actor.thread, key, &catalog)
        || !current_mode(thread, &catalog)
    {
        return Vec::new();
    }
    pending(thread).into_iter().map(|(id, ..)| id).collect()
}

fn selections(
    questions: &[Question],
    mut answers: HashMap<String, Choice>,
) -> Option<Vec<Vec<String>>> {
    // Some model harnesses wrap numeric object keys in a literal pair of quotes.
    for i in 0..questions.len() {
        if let Some(value) = answers.remove(&format!(r#""{i}""#))
            && answers.insert(i.to_string(), value).is_some()
        {
            return None;
        }
    }
    let values = questions::selected(questions, &answers)?;
    values
        .iter()
        .flatten()
        .all(|s| public_text(s))
        .then_some(values)
}

impl Request {
    pub(super) fn readonly(&self) -> bool {
        !matches!(self.action, Action::Respond)
    }

    pub(super) fn waiting_self(&self, thread: &Thread, key: &str) -> bool {
        self.thread_id.as_deref().is_none_or(|id| id == thread.id())
            && visible(thread)
            && thread.has_tool_session(key)
            && pending(thread).is_some()
    }

    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        if self
            .environment_id
            .as_deref()
            .is_some_and(|id| id != "local")
        {
            return Err("Questions are only available in the current local project.".into());
        }
        let peer = peer.filter(|p| serve::there(p)).ok_or(MISSING)?;
        let id = self.thread_id.as_deref().unwrap_or(parent.id());
        let current = id == parent.id();
        let handle = if current {
            parent.clone()
        } else {
            parent
                .engine
                .thread(id)
                .filter(|h| h.slot.space == parent.slot.space)
                .ok_or(MISSING)?
        };
        handle.client(|inner, catalog| {
            let thread = &mut inner.thread;
            if inner.closed || !visible(thread) {
                return Err(MISSING.into());
            }
            let guard = (!current).then(|| owner(parent, thread)).transpose()?;
            let actor = guard.as_ref().map_or(&*thread, |g| &g.thread);
            if !caller(actor, key, catalog)
                || (actor.state() != State::Running && !(current && self.waiting_self(actor, key)))
                || !serve::there(peer)
            {
                return Err(MISSING.into());
            }
            if !self.readonly() && (is_plan(actor) || is_plan(thread)) {
                return Err("Leave plan mode before answering questions.".into());
            }
            let question = pending(thread).filter(|_| current_mode(thread, catalog));
            if matches!(self.action, Action::List) {
                let ids: Vec<_> = question.into_iter().map(|(id, ..)| id).collect();
                return Ok(Reply::Tool(json!({"requestIds":ids})));
            }
            let (id, request, questions) = question.ok_or(MISSING)?;
            if self.request_id.as_deref() != Some(id.as_str()) {
                return Err(MISSING.into());
            }
            if matches!(self.action, Action::Read) {
                let items: Vec<_> = questions
                    .iter()
                    .enumerate()
                    .map(questions::describe)
                    .collect();
                return Ok(Reply::Tool(json!({"requestId":id,"questions":items})));
            }
            let choices = selections(questions, self.answers.ok_or(INVALID)?).ok_or(INVALID)?;
            let provider_id = request.id.clone();
            if !serve::there(peer) {
                return Err(MISSING.into());
            }
            thread
                .answer(catalog, &provider_id, Answer::Allow { choices })
                .map_err(|_| MISSING)?;
            Ok(Reply::Tool(
                json!({"sequence":thread.record().session.event_count()}),
            ))
        })
    }
}
