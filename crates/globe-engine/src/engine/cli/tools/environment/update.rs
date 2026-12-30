use super::super::{
    DesktopAction, Reply, Thread, ThreadHandle, Visibility, desktop, devices::Owner, lock,
    project_create,
};
use super::{Environment, host, local};
use crate::engine::{Engine, serve};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

const INACTIVE: &str =
    "Changing environment preferences requires a live, full-access local chat outside plan mode.";
const CHANGED: &str = "The workspace default changed during review. Read the environment again.";
const DECLINED: &str = "The environment preference change was not approved.";
const REVIEW_TIME: Duration = Duration::from_secs(300);

pub fn preferences_tool() -> Value {
    json!({
        "name":"t3_environment_preferences_update",
        "description":"Change one local Globe preference with approval in the requesting desktop chat. Requires live full access outside plan mode. Set environmentName to a public label or an empty string to reset it. Set defaultThreadEnvMode for new threads, or null to inherit project defaults.",
        "inputSchema":{
            "type":"object","additionalProperties":false,
            "properties":{
                "environmentId":{"const":"local"},
                "environmentName":{"type":"string","maxLength":64},
                "defaultThreadEnvMode":{"enum":["local","worktree",null]}
            },
            "if":{"properties":{"environmentName":{}},"required":["environmentName"]},
            "then":{"properties":{"defaultThreadEnvMode":false}},
            "else":{"properties":{"defaultThreadEnvMode":{}},"required":["defaultThreadEnvMode"]}
        },
        "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":true,"openWorldHint":false}
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "String")]
pub enum Mode {
    Local,
    Worktree,
}

impl TryFrom<String> for Mode {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "local" => Ok(Self::Local),
            "worktree" => Ok(Self::Worktree),
            _ => Err("Use local, worktree or null for the workspace default."),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Update(Patch);

// These settings have separate atomic stores. A request must choose one.
#[derive(Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
enum Patch {
    Name {
        #[serde(
            default,
            deserialize_with = "local",
            skip_serializing_if = "Option::is_none"
        )]
        environment_id: Option<Environment>,
        environment_name: String,
    },
    Workspace {
        #[serde(
            default,
            deserialize_with = "local",
            skip_serializing_if = "Option::is_none"
        )]
        environment_id: Option<Environment>,
        #[serde(deserialize_with = "Option::deserialize")]
        default_thread_env_mode: Option<Mode>,
    },
}

#[derive(Serialize, Deserialize)]
pub enum Action {
    Name {
        project: String,
        name: Option<String>,
    },
    RefreshName,
    Workspace(Workspace),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    id: Uuid,
    pub owner: Owner,
    pub before: Option<Mode>,
    pub after: Option<Mode>,
}

// Only the review crosses the desktop link. The live MCP connection stays on
// the host so a delayed desktop save cannot outlive the requesting call.
pub(in crate::engine) struct Pending {
    review: Workspace,
    key: String,
    peer: UnixStream,
    started: Instant,
    committed: bool,
}

pub(super) fn caller(
    parent: &ThreadHandle,
    thread: &Thread,
    key: &str,
    peer: &UnixStream,
) -> Result<Owner, String> {
    if !serve::there(peer)
        || !thread.permits_tools(key)
        || thread.record().visibility == Visibility::Archived
    {
        return Err(INACTIVE.into());
    }
    let owner = project_create::owner(parent, thread).map_err(|_| INACTIVE)?;
    let root = &thread.record().project;
    let lists = lock(&parent.engine.0.lists);
    if owner.project != parent.slot.space
        || lists.damaged.contains(root)
        || !lists
            .spaces
            .iter()
            .any(|space| space.root == *root && parent.in_project(&lists, space))
    {
        return Err(INACTIVE.into());
    }
    Ok(owner)
}

impl Workspace {
    pub(in crate::engine) fn commit_if_current<T>(
        &self,
        engine: &Engine,
        root: &Path,
        bytes: &[u8],
        commit: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let inactive = || io::Error::other(INACTIVE);
        let mut pending = lock(&engine.0.profile_saves.workspace);
        let pending = pending
            .as_mut()
            .filter(|p| !p.committed && p.review == *self)
            .ok_or_else(inactive)?;
        if host::candidate(bytes)? != self.after
            || host::workspace(root).map_err(io::Error::other)? != self.before
        {
            return Err(io::Error::other(CHANGED));
        }
        let parent = engine.thread(&self.owner.thread).ok_or_else(inactive)?;
        parent
            .read_open(|thread| {
                if pending.started.elapsed() >= REVIEW_TIME
                    || caller(&parent, thread, &pending.key, &pending.peer).as_ref()
                        != Ok(&self.owner)
                {
                    return Err(inactive());
                }
                let result = commit()?;
                pending.committed = true;
                Ok(result)
            })
            .ok_or_else(inactive)?
    }
}

impl Update {
    pub(in crate::engine::cli::tools) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let peer = peer.ok_or(INACTIVE)?;
        let active = |thread: &Thread| caller(parent, thread, key, peer);
        let owner = parent.read_open(active).ok_or(INACTIVE)??;
        let archive = parent.engine.archive().ok_or(INACTIVE)?;
        let root = archive.writable_root().ok_or(INACTIVE)?;
        let name = host::environment_name(root)?;
        let before = host::workspace(root)?;
        let ask = |action| {
            desktop::private(
                parent,
                key,
                Some(peer),
                DesktopAction::EnvironmentPreferences(action),
                REVIEW_TIME,
            )
        };
        match self.0 {
            Patch::Name {
                environment_name, ..
            } => {
                let next = if environment_name.is_empty() {
                    None
                } else {
                    let label = host::validate_environment_name(&environment_name).map_err(
                        |_| "Use a visible, single-line public name of up to 64 characters.",
                    )?;
                    if !host::public_name(&label) {
                        return Err(
                            "Use a public environment name without links or secrets.".into()
                        );
                    }
                    Some(label)
                };
                if name != next {
                    if !matches!(
                        ask(Action::Name {
                            project: owner.project.clone(),
                            name: next.clone()
                        })?,
                        Reply::Tool(Value::Bool(true))
                    ) {
                        return Err(DECLINED.into());
                    }
                    parent
                        .read_open(|thread| {
                            if active(thread)? != owner {
                                return Err(INACTIVE.to_owned());
                            }
                            host::save_environment_name(root, name.as_deref(), next.as_deref())
                        })
                        .ok_or(INACTIVE)??;
                    desktop::private(
                        parent,
                        key,
                        Some(peer),
                        DesktopAction::EnvironmentPreferences(Action::RefreshName),
                        Duration::from_secs(20),
                    )
                    .map_err(
                        |_| "Name saved. Restart the active share to refresh its display name.",
                    )?;
                }
            }
            Patch::Workspace {
                default_thread_env_mode: after,
                ..
            } if before != after => {
                let review = Workspace {
                    id: Uuid::new_v4(),
                    owner: owner.clone(),
                    before,
                    after,
                };
                let pending = &parent.engine.0.profile_saves.workspace;
                {
                    let mut pending = lock(pending);
                    if pending.is_some() {
                        return Err("Finish the current workspace preference review first.".into());
                    }
                    *pending = Some(Pending {
                        review: review.clone(),
                        key: key.to_owned(),
                        peer: peer.try_clone().map_err(|_| INACTIVE)?,
                        started: Instant::now(),
                        committed: false,
                    });
                }
                let answer = ask(Action::Workspace(review));
                let committed = lock(pending)
                    .take()
                    .is_some_and(|request| request.committed);
                if !matches!(answer?, Reply::Tool(Value::Bool(true))) || !committed {
                    return Err(DECLINED.into());
                }
                if host::workspace(root)? != after {
                    return Err(CHANGED.into());
                }
            }
            Patch::Workspace { .. } => {}
        }
        let mut result = host::read(root, parent.engine.thread_groups_enabled())?;
        if parent.read_open(active).ok_or(INACTIVE)?? != owner {
            return Err(INACTIVE.into());
        }
        Ok(Reply::Tool(result["preferences"].take()))
    }
}
