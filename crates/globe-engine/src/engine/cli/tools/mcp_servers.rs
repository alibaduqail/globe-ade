//! The host keeps the proposed profile. Only a decision for this private
//! desktop request can commit it, while the originating turn is still live.
mod catalog;
mod settings;
#[cfg(test)]
mod tests;

use super::{
    DesktopAction, InteractionMode, Permissions, Reply, Thread, ThreadHandle, Visibility, desktop,
    devices::Owner, independent, lock,
};
use crate::{engine::serve, mcp_gateway};
pub use catalog::tools;
use globe_core::{
    policy::{self, Capability},
    runtime::servers::Config,
};
use serde_json::Value;
pub use settings::{Action, Read, Update};
use std::{os::unix::net::UnixStream, time::Duration};

const STALE: &str = "This request needs a live agent turn in the same local project.";
const WRITE: &str = "Changing MCP servers needs a full-access local chat outside plan mode.";

#[derive(Clone, Copy)]
enum Access {
    Read,
    Update,
}

fn caller(
    parent: &ThreadHandle,
    thread: &Thread,
    key: &str,
    peer: &UnixStream,
    project: Option<&str>,
    access: Access,
) -> Result<Owner, String> {
    let record = thread.record();
    let policy = policy::current();
    policy.require(Capability::Desktop)?;
    let running = thread.agent_modes().ok_or(STALE)?;
    policy.check_mode(record.permissions)?;
    policy.check_mode(running.0)?;
    parent
        .engine
        .catalog()
        .check_policy(thread.active_choice())?;
    let owner = Owner::current(thread).ok_or(STALE)?;
    if !serve::there(peer)
        || !thread.permits_tools(key)
        || record.visibility == Visibility::Archived
        || thread.stopping()
        || thread.held()
        || record.origin.is_some()
        || record.board_agent().is_some()
        || owner.project != parent.slot.space
        || project.is_some_and(|id| id != owner.project)
    {
        return Err(STALE.into());
    }
    {
        let lists = lock(&parent.engine.0.lists);
        if lists.damaged.contains(&record.project)
            || !lists
                .spaces
                .iter()
                .any(|space| space.root == record.project && parent.in_project(&lists, space))
        {
            return Err(STALE.into());
        }
    }
    if matches!(access, Access::Update) {
        let full = (Permissions::Bypass, InteractionMode::Default);
        if (record.permissions, record.interaction) != full
            || running != full
            || !independent::can_launch(thread)
        {
            return Err(WRITE.into());
        }
    }
    Ok(owner)
}

impl Read {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let peer = peer.ok_or(STALE)?;
        let project = self.project_id.as_deref();
        let active = || {
            parent
                .read_open(|t| caller(parent, t, key, peer, project, Access::Read))
                .ok_or(STALE)?
        };
        let owner = active()?;
        let archive = parent.engine.archive().ok_or(STALE)?;
        let value = settings::describe(&Config::read(archive.root())?, project);
        if active()? != owner {
            return Err(STALE.into());
        }
        Ok(Reply::Tool(value))
    }
}

impl Update {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let peer = peer.ok_or(STALE)?;
        let name = self.name.clone();
        let scope = self.project_id.clone();
        let project = scope.as_deref();
        let active = |t: &Thread| caller(parent, t, key, peer, project, Access::Update);
        let owner = parent.read_open(active).ok_or(STALE)??;
        let archive = parent.engine.archive().ok_or(STALE)?;
        let root = archive.writable_root().ok_or(STALE)?;
        let current = Config::read(root)?;
        let next = self.propose(&current)?;
        if next == current {
            if parent.read_open(active).ok_or(STALE)?? != owner {
                return Err(STALE.into());
            }
        } else {
            let review = Action::review(&owner.project, project, &name, &current, &next)?;
            let answer = desktop::private(
                parent,
                key,
                Some(peer),
                DesktopAction::McpServers(review),
                Duration::from_secs(300),
            )?;
            if !matches!(answer, Reply::Tool(Value::Bool(true))) {
                return Err("The MCP server change was declined.".into());
            }
            let _profile = mcp_gateway::lock_settings(root, &current)?;
            parent
                .read_open(|thread| {
                    if active(thread)? != owner {
                        return Err(STALE.to_owned());
                    }
                    next.write(root)
                })
                .ok_or(STALE)??;
        }
        Ok(Reply::Tool(settings::describe(&next, project)))
    }
}
