//! The current thread's checkout selects the tracker for both reads and reviewed writes.
use super::{Reply, ThreadHandle, forge::clean_tracker_text as clean, tools};
use crate::history::Visibility;
use globe_core::git::{Workspace, issues::Client};
use serde_json::Value;

mod request;
#[cfg(test)]
mod tests;
mod write;
pub use request::{List, Read};
pub(super) use write::Write;
pub use write::{Comment, Create, SetState};

const STALE: &str = "This issue tool session is no longer active.";

fn active(parent: &ThreadHandle, key: &str) -> Result<Workspace, String> {
    parent.read(|thread| {
        if !thread.permits_tools(key)
            || thread.record().visibility == Visibility::Archived
            || thread.record().board_agent().is_some()
        {
            return Err(STALE.into());
        }
        thread.workspace().ok_or_else(|| STALE.into())
    })
}

fn inspect(
    parent: &ThreadHandle,
    key: &str,
    fetch: impl FnOnce(&Client, &str) -> Result<Value, String>,
) -> Result<Reply, String> {
    let workspace = active(parent, key)?;
    let result = fetch(&Client::open(&workspace)?, &parent.slot.space)?;
    if active(parent, key)? != workspace {
        return Err(STALE.into());
    }
    if serde_json::to_vec(&result).map_or(true, |data| data.len() > 512 << 10) {
        return Err(
            "The response is too large. Reduce the page size or open the issue in Globe.".into(),
        );
    }
    Ok(Reply::Tool(result))
}

impl List {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        inspect(parent, key, |client, id| self.fetch(client, id))
    }
}

impl Read {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        inspect(parent, key, |client, id| {
            let mut issue = self.fetch(client, id)?;
            issue["writable"] = Value::Bool(write::caller(parent, key).is_ok());
            Ok(issue)
        })
    }
}
