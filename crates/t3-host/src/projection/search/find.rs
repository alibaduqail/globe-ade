use super::{
    Fault, Shared, Space, Stop, ThreadHandle, Value, compact, fold, ids, json, messages, query,
    transcript, visible,
};
use crate::operations;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Request {
    index: Option<usize>,
    offset: Option<i64>,
    start: Option<Start>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    entry_id: String,
    occurrence: usize,
    near: Option<Near>,
}

#[derive(Deserialize)]
struct Near {
    before: String,
    after: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Hit {
    entry_id: String,
    run_id: Option<String>,
    start_index: usize,
    count: usize,
}

impl Start {
    fn occurrence(&self, text: &str, query: &str) -> usize {
        let Some(near) = &self.near else {
            return self.occurrence;
        };
        let before = fold(&near.before);
        let after = fold(&near.after);
        let mut best = (0, 0);
        for (occurrence, (index, _)) in text.match_indices(query).enumerate() {
            let left = before
                .chars()
                .rev()
                .zip(text[..index].chars().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let right = after
                .chars()
                .zip(text[index + query.len()..].chars())
                .take_while(|(a, b)| a == b)
                .count();
            if left + right > best.0 {
                best = (left + right, occurrence);
            }
        }
        best.1
    }
}

pub(crate) async fn thread(
    shared: &Shared,
    space: Space,
    id: &str,
    payload: Value,
) -> Result<Value, Fault> {
    let query = query(&payload, 1)?;
    let request: Request = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    if request
        .start
        .as_ref()
        .and_then(|start| start.near.as_ref())
        .is_some_and(|near| {
            near.before.encode_utf16().count() > 256 || near.after.encode_utf16().count() > 256
        })
    {
        return Err(Fault::Invalid);
    }
    let handle = shared.engine.thread(id).ok_or(Fault::Missing)?;
    let engine = shared.engine.clone();
    let mut result = shared
        .reads
        .perform(move |stop| {
            let result = scan(&handle, &space, &query, request, stop)?;
            if !engine.spaces().contains(&space)
                || handle.read_open(|t| visible(t, &space)) != Some(true)
            {
                return Err(Fault::Missing);
            }
            Ok(result)
        })
        .await?;
    result["snapshotSequence"] = json!(shared.next());
    Ok(result)
}

fn scan(
    handle: &ThreadHandle,
    space: &Space,
    query: &str,
    request: Request,
    stop: &Stop,
) -> Result<Value, Fault> {
    let session = transcript(handle, space)?;
    let sent = handle
        .read_open(|t| operations::sent_messages(t.record()))
        .ok_or(Fault::Missing)?;
    let mut hits = Vec::new();
    let mut total = 0;
    let mut start = 0;
    let mut budget = 32 * 1024 * 1024usize;
    for message in messages(&session) {
        if stop.stopped() || hits.len() >= 100_000 {
            return Err(Fault::Unavailable);
        }
        budget = budget
            .checked_sub(message.text.len())
            .ok_or(Fault::Unavailable)?;
        let text = fold(&compact(message.text));
        let count = text.matches(query).count();
        if count == 0 {
            continue;
        }
        let entry_id = match sent.get(&(message.turn, message.part.checked_sub(1))) {
            Some(sent) if message.source == "user" => sent.id.clone(),
            _ => ids::message(handle.id(), message.turn, message.source, message.part),
        };
        if let Some(at) = &request.start
            && at.entry_id == entry_id
        {
            start = total + at.occurrence(&text, query).min(count);
        }
        hits.push(Hit {
            entry_id,
            run_id: session.turns()[message.turn].prompt.as_ref().map(|_| {
                ids::run_at(
                    handle.id(),
                    message.turn,
                    session.turn_revision(message.turn),
                )
            }),
            start_index: total,
            count,
        });
        total += count;
    }
    let active = match request.index {
        Some(index) => index.min(total.saturating_sub(1)),
        None if total > 0 => (start as i128 + i128::from(request.offset.unwrap_or_default()))
            .rem_euclid(total as i128) as usize,
        None => 0,
    };
    let selected = hits.partition_point(|row| row.start_index + row.count <= active);
    let found = hits.get(selected).map(|row| {
        json!({
            "entryId":row.entry_id,"runId":row.run_id,"occurrence":active-row.start_index
        })
    });
    let navigation: Vec<_> = if hits.len() <= 17 {
        hits.iter().collect()
    } else {
        (0..17)
            .map(|i| &hits[(selected + hits.len() + i - 8) % hits.len()])
            .collect()
    };
    Ok(
        json!({"totalMatches":total,"activeIndex":active,"match":found,"navigation":navigation,"complete":true}),
    )
}
