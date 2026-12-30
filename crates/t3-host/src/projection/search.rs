//! Search only public messages. Peeking at a saved transcript leaves its
//! lazy engine state intact and all disk reads run on the bounded reader pool.
mod find;
use super::{
    Fault, ItemContent, Part, Shared, Space, ThreadHandle, Value, ids, json, time, timeline,
    visible,
};
pub(crate) use find::thread;
use globe_core::{git::Stop, session::Session};
use globe_engine::engine::SupervisedId;
use std::cmp::Reverse;

struct Message<'a> {
    turn: usize,
    part: usize,
    source: &'static str,
    text: &'a str,
}

fn messages(session: &Session) -> impl DoubleEndedIterator<Item = Message<'_>> {
    session
        .turns()
        .iter()
        .enumerate()
        .flat_map(|(index, turn)| {
            let prompt = turn.prompt.as_deref().map(move |text| Message {
                turn: index,
                part: 0,
                source: "user",
                text,
            });
            prompt
                .into_iter()
                .chain(timeline(turn).filter_map(move |entry| {
                    let part = match entry {
                        Part::Item(part) => part,
                        Part::Followup(part) => {
                            return Some(Message {
                                turn: index,
                                part: part + 1,
                                source: "user",
                                text: &turn.followups[part].text,
                            });
                        }
                    };
                    let item = &turn.items[part];
                    let ItemContent::Text(text) = &item.content else {
                        return None;
                    };
                    Some(Message {
                        turn: index,
                        part,
                        source: "assistant",
                        text,
                    })
                }))
        })
}

fn transcript(handle: &ThreadHandle, space: &Space) -> Result<Session, Fault> {
    let transcript = handle
        .read_open(|thread| visible(thread, space).then(|| thread.transcript()))
        .flatten()
        .ok_or(Fault::Missing)?;
    transcript.read().map_err(|_| Fault::Unavailable)
}

fn compact(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    line
}

fn fold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '‘' | '’' => '\'',
            '“' | '”' => '"',
            'İ' => 'i',
            'ς' | 'Σ' => 'σ',
            _ => c.to_lowercase().next().unwrap_or(c),
        })
        .collect()
}

fn query(payload: &Value, min: usize) -> Result<String, Fault> {
    let query = payload["query"]
        .as_str()
        .filter(|s| s.trim() == *s && (min..=200).contains(&s.encode_utf16().count()))
        .ok_or(Fault::Invalid)?;
    let folded = fold(&compact(query));
    if folded.is_empty() {
        return Err(Fault::Invalid);
    }
    Ok(folded)
}

fn snippet(text: &str, query: &str) -> Option<String> {
    let line = compact(text);
    let folded = fold(&line);
    let offset = folded.find(query).or_else(|| {
        let mut words = query.split_whitespace();
        let first = folded.find(words.next()?)?;
        words.all(|word| folded.contains(word)).then_some(first)
    })?;
    // Case folding keeps one character per input character. Count UTF-16
    // units for the wire limit, including emoji occupying two units.
    let start = folded[..offset].chars().count().saturating_sub(16);
    let mut units = 0;
    Some(
        line.chars()
            .skip(start)
            .take_while(|c| {
                units += c.len_utf16();
                units <= 240
            })
            .collect(),
    )
}

fn latest_match(
    handle: &ThreadHandle,
    space: &Space,
    query: &str,
    budget: &mut usize,
    stop: &Stop,
) -> Option<Value> {
    let session = transcript(handle, space).ok()?;
    for message in messages(&session).rev().take(2048) {
        if stop.stopped() || *budget == 0 {
            break;
        }
        let text = message.text;
        let end = text.floor_char_boundary(text.len().min(*budget).min(256 * 1024));
        *budget -= end;
        let Some(snippet) = snippet(&text[..end], query) else {
            continue;
        };
        let (id, at) = handle.read_open(|thread| {
            if !visible(thread, space) {
                return None;
            }
            let record = thread.record();
            let sent = (message.source == "user")
                .then(|| {
                    record
                        .deliveries
                        .iter()
                        .find(|delivery| {
                            delivery.turn == Some(message.turn)
                                && delivery.followup == message.part.checked_sub(1)
                        })
                        .map(|delivery| delivery.id.as_str())
                })
                .flatten()
                .and_then(SupervisedId::from_delivery)
                .and_then(|id| id.message);
            let id = sent.unwrap_or_else(|| {
                ids::message(handle.id(), message.turn, message.source, message.part)
            });
            let at = record
                .sources
                .get(&message.turn)
                .and_then(|s| s.at_ms)
                .map(time);
            Some((id, at))
        })??;
        return Some(json!({
            "threadId":handle.id(), "projectId":space.id(), "messageId":id,
            "source":message.source, "snippet":snippet, "messageCreatedAt":at,
        }));
    }
    None
}

pub(crate) async fn project(shared: &Shared, space: Space, payload: Value) -> Result<Value, Fault> {
    let query = query(&payload, 2)?;
    let limit = match payload.get("limit") {
        None => 50,
        Some(value) => value
            .as_u64()
            .filter(|n| (1..=50).contains(n))
            .ok_or(Fault::Invalid)? as usize,
    };
    let selected = match payload.get("projectIds") {
        None => true,
        Some(ids) => ids
            .as_array()
            .ok_or(Fault::Invalid)?
            .iter()
            .any(|id| *id == shared.project),
    };
    // Clients rank the titles already in their shell. This host publishes all
    // active rows and never advertises omission of older settled threads.
    if !selected || payload["titlesOnly"] == true {
        return Ok(json!({"matches":[]}));
    }
    let engine = shared.engine.clone();
    shared
        .reads
        .perform(move |stop| {
            let mut candidates = Vec::new();
            for handle in engine.project_threads(&space) {
                if stop.stopped() {
                    return Err(Fault::Unavailable);
                }
                if let Some(Some(at)) = handle
                    .read_open(|thread| visible(thread, &space).then(|| thread.record().updated_ms))
                {
                    candidates.push((Reverse(at), handle));
                }
            }
            candidates.sort_by(|(a, x), (b, y)| a.cmp(b).then_with(|| x.id().cmp(y.id())));
            let mut matches = Vec::new();
            let mut budget = 8 * 1024 * 1024;
            for (_, handle) in candidates.into_iter().take(200) {
                if stop.stopped() || matches.len() == limit || budget == 0 {
                    break;
                }
                if let Some(hit) = latest_match(&handle, &space, &query, &mut budget, stop) {
                    matches.push(hit);
                }
            }
            if stop.stopped() || !engine.spaces().contains(&space) {
                return Err(Fault::Missing);
            }
            Ok(json!({"matches":matches}))
        })
        .await
}
