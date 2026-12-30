mod checkout;

use super::{Model, Provider, Reply, ThreadHandle, Visibility, independent, tasks};
use crate::engine::Space;
use checkout::Checkout;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::num::NonZeroUsize;

const MISSING: &str = "Only this thread's local project is available.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Environment {
    Local,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectList {
    #[serde(default)]
    cursor: usize,
    limit: Option<NonZeroUsize>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectRead {
    project_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeStatus {}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RefKind {
    #[default]
    All,
    Local,
    Remote,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeList {
    environment_id: Option<Environment>,
    thread_id: Option<String>,
    query: Option<String>,
    cursor: usize,
    limit: Option<usize>,
    ref_kind: RefKind,
    include_matching_remote_refs: bool,
}

pub(super) fn project(
    parent: &ThreadHandle,
    key: &str,
    requested: Option<&str>,
) -> Result<Space, String> {
    independent::actor(parent, key)?;
    if requested.is_some_and(|id| id != parent.slot.space) {
        return Err(MISSING.into());
    }
    parent
        .engine
        .spaces()
        .into_iter()
        .find(|s| s.id() == parent.slot.space)
        .ok_or_else(|| MISSING.into())
}

fn summary(space: &Space) -> Value {
    let title = match space.name.trim() {
        "" => "Globe project",
        name => name,
    };
    json!({"id":space.id(),"title":title,"workspaceRoot":space.root.to_string_lossy()})
}

pub(super) fn selection(model: &Model) -> Value {
    match (model.provider, &model.backend) {
        (Provider::Claude, None) => {
            json!({"instanceId":"claudeAgent","model":model.id.as_deref().unwrap_or("default")})
        }
        (Provider::Codex, None) => {
            json!({"instanceId":"codex","model":model.id.as_deref().unwrap_or("default")})
        }
        _ => Value::Null,
    }
}

pub(super) fn detail(space: &Space) -> Reply {
    let mut value = summary(space);
    value["defaultModelSelection"] = selection(&space.model);
    value["note"] = json!(
        "Globe keeps project scripts in the desktop and does not record project creation or update times. Only built-in model selections are shown."
    );
    value["deletedAt"] = Value::Null;
    Reply::Tool(value)
}

impl ProjectList {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        let space = project(parent, key, None)?;
        let projects = if self.cursor == 0 {
            vec![summary(&space)]
        } else {
            Vec::new()
        };
        Ok(Reply::Tool(json!({"projects":projects,"nextCursor":null})))
    }
}

impl ProjectRead {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        Ok(detail(&project(parent, key, Some(&self.project_id))?))
    }
}

fn inspect(
    parent: &ThreadHandle,
    key: &str,
    thread_id: Option<&str>,
    read: impl FnOnce(&Checkout) -> Result<Value, String>,
) -> Result<Reply, String> {
    let select = || {
        let space = project(parent, key, None)?;
        let handle = match thread_id {
            Some(id) if id != parent.id() => {
                tasks::child(parent, id).or_else(|_| independent::find(parent, id, false))?
            }
            _ => parent.clone(),
        };
        let workspace = handle
            .read_open(|thread| {
                let record = thread.record();
                if record.project != space.root
                    || record.visibility == Visibility::Archived
                    || record.board_agent().is_some()
                {
                    return None;
                }
                thread.workspace()
            })
            .flatten()
            .ok_or(MISSING)?;
        Checkout::open(&space.root, &workspace)
    };
    let checkout = select()?;
    let result = read(&checkout)?;
    if select()? != checkout {
        return Err("This thread's checkout changed. Try again.".into());
    }
    independent::actor(parent, key)?;
    Ok(Reply::Tool(result))
}

impl WorktreeStatus {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        inspect(parent, key, None, Checkout::status)
    }
}

impl WorktreeList {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        if self.limit.is_some_and(|limit| !(1..=200).contains(&limit))
            || self.query.as_deref().is_some_and(|query| {
                let query = query.trim_ascii();
                query.is_empty()
                    || query.encode_utf16().count() > 4096
                    || query.chars().any(char::is_control)
            })
        {
            return Err(
                "Use a nonblank search of up to 4,096 characters and a limit from 1 to 200.".into(),
            );
        }
        inspect(parent, key, self.thread_id.as_deref(), |checkout| {
            checkout.refs(&self)
        })
    }
}
