//! Bind each command ID to a method and body for the life of its receipt.
//! Only small typed outcomes survive delivery. A projection is always rebuilt
//! from the caller's current scope. The engine owns durable prompt identities.
use super::{Fault, Shared};
use crate::operations::{self, Attempt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    sync::{MutexGuard, PoisonError},
};

#[derive(Clone)]
enum Applied {
    Launch(String, u64),
    Dispatch(u64),
}

struct Entry {
    fingerprint: [u8; 32],
    result: Option<Result<Applied, Fault>>,
}

#[derive(Default)]
pub(crate) struct Receipts {
    entries: HashMap<String, Entry>,
    completed: VecDeque<String>,
}

struct Reservation<'a> {
    shared: &'a Shared,
    key: Option<String>,
    attempt: Attempt,
}

impl Shared {
    fn receipts(&self) -> MutexGuard<'_, Receipts> {
        self.commands.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

enum Booking<'a> {
    Existing(Applied),
    New(Reservation<'a>),
}

fn book<'a>(shared: &'a Shared, payload: &Value, launch: bool) -> Result<Booking<'a>, Fault> {
    let key = payload["commandId"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .ok_or(Fault::Invalid)?;
    if operations::reserved(key)
        || payload["messageId"]
            .as_str()
            .is_some_and(operations::reserved)
        || payload["initialMessage"]["messageId"]
            .as_str()
            .is_some_and(operations::reserved)
    {
        return Err(Fault::Invalid);
    }
    let mut hash = Sha256::new();
    hash.update([u8::from(launch)]);
    hash.update(serde_json::to_vec(payload).map_err(|_| Fault::Invalid)?);
    let fingerprint = hash.finalize().into();
    let reserve = |attempt| {
        Booking::New(Reservation {
            shared,
            key: Some(key.to_owned()),
            attempt,
        })
    };
    let mut cache = shared.receipts();
    if let Some(record) = cache.entries.get_mut(key) {
        if record.fingerprint != fingerprint {
            return Err(Fault::Stale);
        }
        if matches!(record.result, Some(Err(Fault::Unknown)))
            && (launch || payload["type"] == "message.dispatch")
        {
            // A socket can disappear while the engine commits. Pin the
            // same entry until the lookup finishes or is interrupted too.
            record.result = None;
            cache.completed.retain(|id| id != key);
            return Ok(reserve(Attempt::Reconcile));
        }
        return record
            .result
            .clone()
            .ok_or(Fault::Busy)?
            .map(Booking::Existing);
    }
    if cache.entries.len() >= 1024 {
        let removed = cache.completed.pop_front().ok_or(Fault::Busy)?;
        cache.entries.remove(&removed);
    }
    cache.entries.insert(
        key.to_owned(),
        Entry {
            fingerprint,
            result: None,
        },
    );
    Ok(reserve(Attempt::Submit))
}

impl Reservation<'_> {
    fn finish(&mut self, result: Result<Applied, Fault>) {
        let Some(key) = self.key.take() else { return };
        let mut cache = self.shared.receipts();
        if let Some(entry) = cache.entries.get_mut(&key) {
            entry.result = Some(result);
            cache.completed.push_back(key);
        }
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.finish(Err(Fault::Unknown));
    }
}

pub(super) async fn change(shared: &Shared, launch: bool, payload: Value) -> Result<Value, Fault> {
    if !shared.access.operate {
        return Err(Fault::Denied);
    }
    let space = shared.space().ok_or(Fault::Denied)?;
    let applied = match book(shared, &payload, launch)? {
        Booking::Existing(result) => result,
        Booking::New(mut reservation) => {
            let outcome = if launch {
                operations::launch_request(shared, &space, payload, reservation.attempt)
                    .await
                    .map(|id| Applied::Launch(id, shared.next()))
            } else {
                operations::dispatch_request(shared, &space, payload, reservation.attempt)
                    .await
                    .map(|()| Applied::Dispatch(shared.next()))
            };
            reservation.finish(outcome.clone());
            outcome?
        }
    };
    match applied {
        Applied::Launch(id, sequence) => {
            let projection = crate::projection::load(shared, &id).await?;
            let mut receipt = json!({"threadId":id,"resumed":false,"sequence":sequence});
            receipt["projection"] = projection;
            Ok(receipt)
        }
        Applied::Dispatch(sequence) => Ok(json!({"sequence":sequence})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use globe_engine::engine::Engine;

    #[test]
    fn direct_receipts_cannot_claim_agent_ids_or_change_a_retry() {
        let shared = Shared::new(Engine::new(None), "project".into(), Default::default(), 0);
        for prefix in [
            "mcp:",
            "orbit.launch.",
            "orbit.send.",
            "orbit.schedule.",
            "orbit.workflow.",
            "orbit.copy.",
            "orbit.transfer.",
            "orbit.clone.",
            "orbit.issue.",
        ] {
            let private = format!("{prefix}reserved");
            for (launch, body) in [
                (true, json!({"commandId":private})),
                (
                    true,
                    json!({"commandId":"create","initialMessage":{"messageId":private}}),
                ),
                (false, json!({"commandId":private,"messageId":"message"})),
                (false, json!({"commandId":"edit","messageId":private})),
            ] {
                assert!(
                    matches!(book(&shared, &body, launch), Err(Fault::Invalid)),
                    "{body}"
                );
            }
        }
        assert!(shared.receipts().entries.is_empty());
        let body = json!({"commandId":"edit","type":"queued-run.edit","runId":"q","text":"After"});
        let Booking::New(mut pending) = book(&shared, &body, false).unwrap() else {
            panic!("already booked")
        };
        assert!(matches!(book(&shared, &body, false), Err(Fault::Busy)));
        pending.finish(Ok(Applied::Dispatch(42)));
        assert!(matches!(
            book(&shared, &body, false),
            Ok(Booking::Existing(Applied::Dispatch(42)))
        ));
        assert!(matches!(book(&shared, &body, true), Err(Fault::Stale)));
        let mut altered = body;
        altered["text"] = json!("Changed");
        assert!(matches!(book(&shared, &altered, false), Err(Fault::Stale)));
        shared.engine.shutdown();
    }
}
