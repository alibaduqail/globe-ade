use super::{Reply, Thread, ThreadHandle, Visibility, independent, is_plan, tasks};
use crate::{
    models::Catalog,
    thread::{Queue, QueueChange},
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

const MISSING: &str = "The queued message is no longer available.";
const CHANGED: &str = "Queue or settings changed. Read the queue again before editing.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    List,
    Read,
    Edit,
    Cancel,
    Reorder,
    PromoteToSteer,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    action: Op,
    thread_id: Option<String>,
    queued_run_id: Option<String>,
    text: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "before"
    )]
    before_run_id: Option<Option<String>>,
    target_run_id: Option<String>,
    cursor: Option<usize>,
    limit: Option<usize>,
}

// An explicit null moves the entry to the end. Omission is a malformed reorder.
fn before<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

fn entry(id: &str, text: &str, limit: usize) -> Value {
    let end = text.char_indices().nth(limit).map(|(i, _)| i);
    json!({"queuedRunId":id,"text": &text[..end.unwrap_or(text.len())],"truncated":end.is_some()})
}

fn number(queue: &Queue, id: &str) -> Result<usize, String> {
    queue
        .pending_entries()
        .find_map(|(n, key, ..)| (id == key).then_some(n))
        .ok_or_else(|| MISSING.into())
}

impl Request {
    pub(super) fn readonly(&self) -> bool {
        matches!(self.action, Op::List | Op::Read)
    }

    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        let id = self.thread_id.as_deref().unwrap_or(parent.id());
        let current = id == parent.id();
        let handle = if current {
            parent.clone()
        } else {
            tasks::child(parent, id).or_else(|_| independent::find(parent, id, false))?
        };
        if !current {
            let _ = handle.opened().recv_blocking();
        }
        independent::actor(parent, key)?;
        let result = handle.client(|inner, catalog| {
            let t = &mut inner.thread;
            let allowed = if current {
                t.permits_tools(key)
            } else {
                tasks::shared_with(t, parent) || independent::owned(parent, t, false).is_some()
            };
            if !allowed
                || t.record().visibility == Visibility::Archived
                || t.record().board_agent().is_some()
            {
                return Err(MISSING.into());
            }
            if !self.readonly() && is_plan(t) {
                return Err("Leave plan mode before changing this queue.".into());
            }
            self.apply(t, catalog)
        })?;
        independent::actor(parent, key)?;
        Ok(Reply::Tool(result))
    }

    fn apply(self, thread: &mut Thread, catalog: &Catalog) -> Result<Value, String> {
        let queue = thread.queue();
        if matches!(self.action, Op::List) {
            let cursor = self.cursor.unwrap_or(0);
            let limit = self.limit.unwrap_or(20);
            if !(1..=100).contains(&limit) {
                return Err("Choose a limit between 1 and 100.".into());
            }
            let mut page = queue.pending_entries().skip(cursor);
            let items: Vec<_> = page
                .by_ref()
                .take(limit)
                .map(|(_, id, _, m)| entry(id, &m.text, 1000))
                .collect();
            let next = page.next().map(|_| cursor + items.len());
            return Ok(json!({"items":items,"nextCursor":next}));
        }
        let id = self
            .queued_run_id
            .as_deref()
            .ok_or("Provide queuedRunId.")?;
        let n = number(queue, id)?;
        if matches!(self.action, Op::Read) {
            return Ok(entry(id, &queue.message(n).ok_or(MISSING)?.text, 16_000));
        }
        let change = match self.action {
            Op::Edit => QueueChange::Edit(self.text.ok_or("Provide replacement text.")?),
            Op::Cancel => QueueChange::Cancel,
            Op::Reorder => QueueChange::MoveBefore(
                self.before_run_id
                    .ok_or("Provide beforeRunId or null.")?
                    .as_deref()
                    .map(|id| number(queue, id))
                    .transpose()?,
            ),
            Op::PromoteToSteer => QueueChange::Steer(
                self.target_run_id
                    .ok_or("Provide the active targetRunId.")?,
            ),
            Op::List | Op::Read => unreachable!(),
        };
        thread
            .change_queued(catalog, n, change)
            .map_err(|why| match why {
                crate::thread::Refusal::Empty => {
                    "Provide non-empty text up to 100,000 characters without a slash command."
                }
                _ => CHANGED,
            })?;
        Ok(json!({"queuedRunId":id,"queued":thread.queue().len()}))
    }
}
