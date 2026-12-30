//! Checkpoint ordinals select immutable snapshots. Neither a repository path
//! nor a revision from the wire is ever passed to Git.
#[cfg(test)]
mod tests;

use crate::{Fault, projection};
use globe_core::{
    git::{self, Kept, Stop},
    session::TurnState,
};
use globe_engine::{
    engine::{Space, ThreadHandle},
    thread::Thread,
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_PATCH: usize = 2 * 1024 * 1024;
const TRUNCATED: &str = "\n\n[truncated]";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Range {
    thread_id: String,
    from_turn_count: usize,
    to_turn_count: usize,
    #[serde(default = "ignore_whitespace")]
    ignore_whitespace: bool,
}

fn ignore_whitespace() -> bool {
    true
}

impl Range {
    fn parse(mut payload: Value, full: bool) -> Result<Self, Fault> {
        let fields = payload.as_object_mut().ok_or(Fault::Invalid)?;
        if full && fields.insert("fromTurnCount".into(), json!(0)).is_some() {
            return Err(Fault::Invalid);
        }
        let range: Self = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        if range.from_turn_count > range.to_turn_count {
            return Err(Fault::Invalid);
        }
        Ok(range)
    }

    fn endpoints<'a>(&self, thread: &'a Thread) -> Option<(&'a Kept, &'a Kept)> {
        let record = thread.record();
        let source = |index: usize| {
            let turn = record.session.turns().get(index)?;
            if turn.prompt.is_none() || !matches!(turn.state, TurnState::Finished(_)) {
                return None;
            }
            record.sources.get(&index)
        };
        let last = self.to_turn_count.checked_sub(1)?;
        let end = source(last)?;
        // A user can edit files between prompts. A single turn starts at its
        // own saved baseline, even if the preceding turn has an after image.
        let before = match self.from_turn_count {
            n if n == last => end.kept.as_ref()?,
            0 => source(0)?.kept.as_ref()?,
            n => source(n - 1)?.after.as_ref()?,
        };
        let after = end.after.as_ref()?;
        if !before.same_scope(after) {
            return None;
        }
        for index in self.from_turn_count..=last {
            let turn = source(index)?;
            if turn
                .kept
                .iter()
                .chain(&turn.after)
                .any(|snapshot| !before.same_scope(snapshot))
                || before.repositories().next().is_some() && turn.checkpoints().is_none()
            {
                return None;
            }
        }
        Some((before, after))
    }

    fn response(&self, patch: &str) -> Value {
        json!({
            "threadId":self.thread_id, "fromTurnCount":self.from_turn_count,
            "toTurnCount":self.to_turn_count, "diff":patch
        })
    }
}

pub(crate) fn diff(
    handle: &ThreadHandle,
    space: &Space,
    payload: Value,
    full: bool,
    stop: &Stop,
) -> Result<Value, Fault> {
    let range = Range::parse(payload, full)?;
    let eligible = |thread: &Thread| {
        projection::visible(thread, space)
            && thread.record().opened()
            && thread.record().id == range.thread_id
    };
    if range.thread_id != handle.id() {
        return Err(Fault::Missing);
    }
    if stop.stopped() {
        return Err(Fault::Unavailable);
    }
    let snapshot = handle
        .read_open(|thread| {
            if !eligible(thread) {
                return Err(Fault::Missing);
            }
            if range.to_turn_count > thread.record().turn_count() {
                return Err(Fault::Unavailable);
            }
            if range.from_turn_count == range.to_turn_count {
                return Ok(None);
            }
            let (before, after) = range.endpoints(thread).ok_or(Fault::Unavailable)?;
            let target = thread.target().ok_or(Fault::Unavailable)?;
            let turn = thread
                .review_for(range.to_turn_count - 1)
                .ok_or(Fault::Unavailable)?;
            Ok(Some((target, turn.stores, before.clone(), after.clone())))
        })
        .ok_or(Fault::Missing)??;
    let Some((target, stores, before, after)) = snapshot else {
        return Ok(range.response(""));
    };
    let patches = git::turn_patch(
        &target,
        &before,
        &after,
        &stores,
        range.ignore_whitespace,
        MAX_PATCH + 1,
        stop,
    )
    .map_err(|_| Fault::Unavailable)?;
    let mut response = range.response("");
    let mut repositories = Vec::new();
    let patches: Vec<_> = patches
        .iter()
        .map(|(name, bytes)| (name, String::from_utf8_lossy(bytes)))
        .collect();
    let truncated = patches.iter().map(|(_, patch)| patch.len()).sum::<usize>() > MAX_PATCH;
    let mut left = if truncated {
        MAX_PATCH - TRUNCATED.len()
    } else {
        MAX_PATCH
    };
    for (name, mut patch) in patches {
        let last = truncated && patch.len() >= left;
        if last {
            let cut = patch.floor_char_boundary(left);
            let text = patch.to_mut();
            text.truncate(cut);
            text.push_str(TRUNCATED);
        } else {
            left -= patch.len();
        }
        if name.is_empty() {
            response["diff"] = json!(patch);
        } else if !patch.is_empty() {
            repositories.push(json!({
                "name":name, "repositoryPath":projection::checkpoint_repository_path(&target, name),
                "relativePath":name, "diff":patch,
            }));
        }
        if last {
            break;
        }
    }
    if !repositories.is_empty() {
        response["repositories"] = Value::Array(repositories);
    }
    if stop.stopped()
        || handle.read_open(|thread| {
            eligible(thread)
                && thread.target().as_ref() == Some(&target)
                && range.endpoints(thread) == Some((&before, &after))
        }) != Some(true)
    {
        return Err(Fault::Stale);
    }
    Ok(response)
}
