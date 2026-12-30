use super::{INVALID, MISSING, Reply, error, threads};
use crate::{Shared, projection};
use regex::Regex;
use serde_json::{Value, json};
use std::{borrow::Cow, collections::VecDeque, sync::LazyLock};

static WEBHOOK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(/(?:v1\\*/hooks\\*/[0-9a-f]{16}|api\\*/hooks)\\*/[^/\s"'\\]+\\*/)(?:[A-Za-z0-9_-]|%[\da-fA-F]{2})+"#)
        .expect("webhook URL pattern")
});

pub(super) fn redact(text: &str) -> Cow<'_, str> {
    WEBHOOK.replace_all(text, "$1[withheld]")
}

pub(super) async fn widgets(shared: &Shared, space: &super::Space, args: &Value) -> Reply {
    fn redact_webhooks(value: &mut Value) {
        match value {
            Value::String(text) => {
                if let Cow::Owned(safe) = redact(text) {
                    *text = safe;
                }
            }
            Value::Object(fields) => fields.values_mut().for_each(redact_webhooks),
            Value::Array(items) => items.iter_mut().for_each(redact_webhooks),
            _ => {}
        }
    }

    let mut snapshot = crate::connection::home_widgets(shared)
        .await
        .map_err(error)?;
    if shared.space().as_ref() != Some(space) {
        return Err(MISSING);
    }
    let widgets = snapshot["widgets"].as_array_mut().ok_or(MISSING)?;
    let cursor = args["cursor"].as_u64().unwrap_or(0) as usize;
    let limit = args["limit"].as_u64().unwrap_or(50).min(100) as usize;
    widgets.drain(..cursor.min(widgets.len()));
    let more = widgets.len() > limit;
    widgets.truncate(limit);
    widgets.iter_mut().for_each(redact_webhooks);
    if more {
        snapshot["nextCursor"] = json!(cursor + limit);
    }
    Ok(snapshot)
}

// T3's offsets count UTF-16 units. A continuation must always advance, even
// when the requested page would end in the middle of a surrogate pair.
pub(super) fn text_page(text: &str, offset: usize, limit: usize) -> (&str, Option<usize>) {
    let mut units = 0;
    let mut from = None;
    for (at, ch) in text.char_indices() {
        let next = units + ch.len_utf16();
        if next > offset {
            let (start, base) = *from.get_or_insert((at, units));
            if at > start && (next - base > limit || at - start + ch.len_utf8() > 24_000) {
                return (&text[start..at], Some(units));
            }
        }
        units = next;
    }
    (from.map_or("", |(start, _)| &text[start..]), None)
}

fn item(row: &Value, offset: usize, limit: usize) -> Value {
    let message = row["messageId"].as_str();
    let (actor, source) = match row["type"].as_str() {
        Some("assistant_message") => (Some("agent"), Some("provider")),
        Some("user_message") if message.is_some_and(|id| id.starts_with("mcp:")) => {
            (Some("agent"), Some("mcp"))
        }
        Some("user_message") => (Some("user"), Some("server")),
        _ => (None, None),
    };
    let mut item = json!({
        "itemId":row["id"],"position":row["ordinal"],"runId":row["runId"],
        "sourceThreadId":row["threadId"],"visibility":"local",
        "messageId":message,"createdBy":actor,"creationSource":source,"type":row["type"],
        "title":row["title"],"status":row["status"],"updatedAt":row["updatedAt"],
        "text":null,"textTruncated":false
    });
    let body = match row["type"].as_str() {
        Some("user_input_request") => Some(Cow::Owned(row["questions"].to_string())),
        Some("approval_request") => row["reason"].as_str().map(Cow::Borrowed),
        _ => row["text"].as_str().map(Cow::Borrowed),
    };
    if let Some(body) = body {
        let body = redact(&body);
        let (text, next) = text_page(&body, offset, limit);
        item["text"] = json!(text);
        if let Some(next) = next {
            item["nextTextOffset"] = json!(next);
            item["textTruncated"] = json!(true);
        }
    }
    item
}

fn run(row: &Value) -> Value {
    json!({"runId":row["id"],"ordinal":row["ordinal"],"status":row["status"],
        "providerInstanceId":row["providerInstanceId"],"model":row["modelSelection"]["model"],
        "requestedAt":row["requestedAt"],"startedAt":row["startedAt"],"completedAt":row["completedAt"]})
}

pub(super) async fn read(shared: &Shared, id: &str, args: &Value) -> Reply {
    let exact = args["itemId"].as_str();
    if exact.is_none() && args.get("textOffset").is_some() {
        return Err(INVALID);
    }
    let offset = args["textOffset"].as_u64().unwrap_or(0) as usize;
    let after = args["afterPosition"].as_i64().unwrap_or(-1);
    let before = args["beforePosition"].as_i64().unwrap_or(i64::MAX);
    let backward = args.get("afterPosition").is_none() || args.get("beforePosition").is_some();
    let limit = args["limit"].as_u64().unwrap_or(10).min(100) as usize;
    let chars = args["maxCharsPerItem"].as_u64().unwrap_or(500).min(20_000) as usize;

    let (space, handle) = projection::open(shared, id).await.map_err(error)?;
    let mut thread = threads::summary(shared, &space, &handle).ok_or(MISSING)?;
    let mut snapshot = projection::snapshot(shared, &handle, &space, true).map_err(error)?;
    let detail = &mut snapshot["projection"];
    let runs = detail["runs"].as_array().ok_or(MISSING)?;
    let requests = detail["runtimeRequests"].as_array().ok_or(MISSING)?;
    let questions: Vec<_> = requests
        .iter()
        .filter(|request| request["kind"] == "user_input")
        .map(|request| &request["id"])
        .collect();
    if !questions.is_empty() {
        thread["pendingQuestionRequestIds"] = json!(questions);
    }
    thread["pendingRequestCount"] = json!(requests.len());
    thread["titleRegeneration"] = Value::Null;
    thread["archived"] = json!(false);
    thread["runCount"] = json!(runs.len());
    let count = detail["turnItems"]
        .as_array()
        .and_then(|items| items.last())
        .and_then(|row| row["ordinal"].as_u64())
        .map_or(0, |n| n + 1);
    thread["itemCount"] = json!(count);
    let first = exact.is_none() && args.get("afterPosition").is_none() && before as u64 >= count;
    let run_limit = args["runLimit"]
        .as_u64()
        .unwrap_or(u64::from(first))
        .min(50) as usize;
    let recent: Vec<_> = runs.iter().rev().take(run_limit).map(run).collect();
    let mut items = VecDeque::new();
    let mut earlier = false;
    let mut more = false;
    if exact.is_some() {
        let selected = projection::queries::item(shared, id, args)
            .await
            .map_err(error)?;
        if !selected["item"].is_null() {
            items.push_back(item(&selected["item"], offset, chars));
        }
    } else {
        let mut batch = detail["visibleTurnItems"].take();
        let mut cursor = snapshot["historyCursor"].take();
        let mut bytes = 0;
        'pages: loop {
            let rows = batch.as_array().ok_or(MISSING)?;
            for visible in rows.iter().rev() {
                let row = &visible["item"];
                let pos = row["ordinal"].as_i64().ok_or(MISSING)?;
                if args["view"] != "activity"
                    && !matches!(
                        row["type"].as_str(),
                        Some("user_message" | "assistant_message")
                    )
                {
                    continue;
                }
                if pos >= before {
                    more = true;
                    continue;
                }
                if pos <= after || (backward && items.len() == limit) {
                    earlier = true;
                    break 'pages;
                }
                let next = item(row, 0, chars);
                let size = serde_json::to_vec(&next).map_err(|_| INVALID)?.len();
                if backward && !items.is_empty() && bytes + size > 30_000 {
                    earlier = true;
                    break 'pages;
                }
                bytes += size;
                items.push_front(next);
                while items.len() > 1 && (items.len() > limit || bytes > 30_000) {
                    let dropped = items.pop_back().ok_or(MISSING)?;
                    bytes -= serde_json::to_vec(&dropped).map_err(|_| INVALID)?.len();
                    more = true;
                }
            }
            let Some(marker) = cursor.as_str() else { break };
            futures_lite::future::yield_now().await;
            let mut older = projection::history(shared, &handle, &space, marker).map_err(error)?;
            batch = older["items"].take();
            cursor = older["nextCursor"].take();
        }
    }
    let next = items.back().map(|row| &row["position"]);
    let mut result =
        json!({"thread":thread,"recentRuns":recent,"nextPosition":next,"hasMore":more});
    if earlier && let Some(first) = items.front() {
        result["earlierPosition"] = first["position"].clone();
    }
    if items.iter().any(|row| row["textTruncated"] == true) {
        result["note"] =
            json!("Read a cut-off item with its itemId and textOffset set to nextTextOffset.");
    }
    result["items"] = Value::Array(items.into());
    Ok(result)
}
