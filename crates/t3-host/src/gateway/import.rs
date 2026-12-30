use super::{DENIED, INVALID, MISSING, Reply, Shared, Space, error, projection, read::redact};
use crate::Fault;
use globe_core::{
    policy::{self, Capability},
    portable::{Exchange, HandoffPatch, ThreadCopy, shareable_text},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Origin {
    environment_id: String,
    thread_id: String,
    handoff_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Message {
    role: String,
    text: String,
    created_at: String,
}

pub(super) fn source(shared: &Shared) -> Option<&str> {
    let source = shared.gateway.import_from.as_deref()?;
    (source != shared.environment
        && !shared.guest
        && shared.permits_copy()
        && policy::current().require(Capability::Remote).is_ok())
    .then_some(source)
}

pub(super) fn fields(id: &Value, title: &Value, prompt: &Value) -> Value {
    let base = json!({"type":"string","pattern":"^[0-9a-f]{12}$"});
    let diff = json!({"type":"string","minLength":1,"maxLength":49152});
    let repository = json!({
        "type":"object","additionalProperties":false,"required":["repository","base","diff"],
        "properties":{"repository":{"type":"string","pattern":"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$"},
            "base":base,"diff":diff}
    });
    let mut primary = repository.clone();
    primary["properties"]["repository"] = json!({"type":"string","const":"primary"});
    json!({
        "projectId":id, "title":title, "continuationPrompt":prompt,
        "gitPatch":{"type":"object","oneOf":[
            {"type":"object","additionalProperties":false,"required":["base","diff"],
                "properties":{"base":base,"diff":diff}},
            {"type":"object","additionalProperties":false,"required":["repositories"],
                "properties":{"repositories":{"type":"array","minItems":2,"maxItems":4,
                    "description":"Start with primary, then use distinct repository basenames. All diffs together must fit in 48 KiB.",
                    "prefixItems":[primary],"items":repository}}}
        ]},
        "source":{"type":"object","properties":{"environmentId":id,"threadId":id,"handoffId":id},
            "additionalProperties":false,"required":["environmentId","threadId","handoffId"]},
        "messages":{"type":"array","minItems":2,"maxItems":512,"items":{"type":"object",
            "properties":{"role":{"enum":["user","assistant"],"type":"string"},
                "createdAt":{"type":"string","format":"date-time"},
                "text":{"type":"string","minLength":1,"maxLength":131072}},
            "additionalProperties":false,"required":["role","text","createdAt"]}}
    })
}

fn canonical(text: &str) -> bool {
    Uuid::try_parse(text).is_ok_and(|id| !id.is_nil() && id.to_string() == text)
}

fn conversation(messages: Value, key: &str) -> Result<ThreadCopy, &'static str> {
    let messages: Vec<Message> = serde_json::from_value(messages).map_err(|_| INVALID)?;
    if !(2..=512).contains(&messages.len()) || !messages.len().is_multiple_of(2) {
        return Err(INVALID);
    }
    let total = messages.len() / 2;
    let mut exchanges = Vec::with_capacity(total);
    let mut iter = messages.into_iter();
    while let Some(user) = iter.next() {
        let assistant = iter.next().ok_or(INVALID)?;
        if user.role != "user"
            || assistant.role != "assistant"
            || [&user, &assistant].iter().any(|m| {
                m.created_at.len() > 64
                    || m.created_at.parse::<jiff::Timestamp>().is_err()
                    || matches!(redact(&m.text), Cow::Owned(_))
            })
        {
            return Err(INVALID);
        }
        exchanges.push(Exchange {
            user: user.text,
            assistant: assistant.text,
        });
    }
    // The sender reviewed this complete transcript. Never silently accept a
    // subset if the receiver's content policy or budget rejects an exchange.
    ThreadCopy::select(key, total, exchanges.into_iter())
        .filter(|copy| copy.omitted == 0)
        .ok_or(INVALID)
}

pub(super) async fn receive(shared: &Shared, space: &Space, mut args: Value) -> Reply {
    let expected = source(shared).ok_or(DENIED)?;
    let origin: Origin = serde_json::from_value(args["source"].take()).map_err(|_| INVALID)?;
    if origin.environment_id != expected {
        return Err(DENIED);
    }
    let title = args["title"].as_str().ok_or(INVALID)?.trim().to_owned();
    if !canonical(&origin.thread_id)
        || !canonical(&origin.handoff_id)
        || !shareable_text(&title)
        || title.chars().any(char::is_control)
        || matches!(redact(&title), Cow::Owned(_))
    {
        return Err(INVALID);
    }
    let continuation = match args.get("continuationPrompt") {
        None => None,
        Some(Value::String(text)) if matches!(redact(text), Cow::Borrowed(_)) => Some(text.clone()),
        Some(_) => return Err(INVALID),
    };
    let continuation = if let Some(value) = args.get_mut("gitPatch") {
        if !shared.gateway.receive_patches {
            return Err(DENIED);
        }
        // Serde also accepts positional arrays for structs. Only named fields are on the wire.
        if let Some(entries) = value.get("repositories").and_then(Value::as_array)
            && !entries.iter().all(Value::is_object)
        {
            return Err(INVALID);
        }
        let patch: HandoffPatch = serde_json::from_value(value.take()).map_err(|_| INVALID)?;
        let draft = patch.draft(continuation.as_deref()).ok_or(INVALID)?;
        if !matches!(redact(&draft), Cow::Borrowed(_)) {
            return Err(INVALID);
        }
        Some(draft)
    } else {
        continuation
    };
    let key = json!([expected, origin.thread_id, origin.handoff_id]).to_string();
    let copy = conversation(args["messages"].take(), &key)?;
    let project = space.clone();
    let scope = shared.clone();
    let (id, created) = shared
        .reads
        .perform(move |stop| {
            if stop.stopped()
                || source(&scope).is_none()
                || scope.space().as_ref() != Some(&project)
            {
                return Err(Fault::Denied);
            }
            scope
                .engine
                .import_handoff(&project, copy, &key, &title, continuation.as_deref())
                .map_err(crate::operations::rejection)
        })
        .await
        .map_err(error)?;
    let handle = shared.engine.thread(&id).ok_or(MISSING)?;
    if shared.space().as_ref() != Some(space) || projection::shell(&handle, space).is_none() {
        return Err(MISSING);
    }
    Ok(json!({"threadId":id,"projectId":space.id(),"runId":null,"created":created}))
}
