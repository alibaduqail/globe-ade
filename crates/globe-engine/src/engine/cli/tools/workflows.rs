pub use super::super::workflows::Request;
use super::{
    DesktopAction, InteractionMode, Model, Permissions, Reply, ThreadHandle, desktop, independent,
    is_plan, tasks,
};
use crate::engine::{serve, space_id};
use globe_core::policy::{self, Capability, Policy};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{os::unix::net::UnixStream, time::Duration};

type Modes = (Permissions, InteractionMode);

fn authorize(
    policy: &Policy,
    selected: Modes,
    running: Modes,
    readonly: bool,
) -> Result<(), String> {
    policy.check_mode(selected.0)?;
    policy.check_mode(running.0)?;
    if readonly {
        return Ok(());
    }
    policy.require(Capability::Desktop)?;
    let ceiling = super::super::workflows::runtime_ceiling(policy);
    if selected != running || selected.1 != InteractionMode::Default || Some(selected.0) != ceiling
    {
        return Err(
            "Changing workflows requires the highest permitted access outside plan mode.".into(),
        );
    }
    Ok(())
}

const STALE: &str = "This workflow request needs the original live conversation.";

impl Request {
    pub(in crate::engine::cli) fn check_launch(model: &Model, text: &str) -> Result<(), String> {
        if model.backend.is_some() || model.provider.driver().is_none() {
            return Err("Choose built-in Claude Code or Codex for agent workflow steps.".into());
        }
        independent::prompt(text)
    }

    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let readonly = self.readonly();
        let caller = || -> Result<(u64, usize), String> {
            if !readonly && !peer.is_some_and(serve::there) {
                return Err(STALE.into());
            }
            parent
                .read_open(|thread| {
                    let record = thread.record();
                    if !thread.permits_tools(key)
                        || !thread.open()
                        || thread.session_lost()
                        || !record.session.turn_open()
                        || record.board_agent().is_some()
                        || space_id(&record.project) != parent.slot.space
                        || (!readonly
                            && (!independent::can_launch(thread) || record.origin.is_some()))
                    {
                        return Err(STALE.into());
                    }
                    authorize(
                        policy::current(),
                        (record.permissions, record.interaction),
                        thread.agent_modes().ok_or(STALE)?,
                        readonly,
                    )?;
                    Ok((thread.agent().ok_or(STALE)?, record.turn_count()))
                })
                .ok_or(STALE)?
        };
        let turn = caller()?;
        let check = || -> Result<(), String> {
            if caller()? == turn {
                Ok(())
            } else {
                Err(STALE.into())
            }
        };
        let result = parent.engine.agent_workflow(
            parent.id(),
            &parent.slot.space,
            self,
            |request| {
                check()?;
                let answer = desktop::private(
                    parent,
                    key,
                    peer,
                    DesktopAction::Confirm(Box::new(request.clone())),
                    Duration::from_secs(300),
                )?;
                if !matches!(answer,Reply::Tool(ref value) if request.accepts(value)) {
                    return Err("The workflow action was not approved.".into());
                }
                check()
            },
            check,
        )?;
        check()?;
        Ok(Reply::Tool(result))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Environment {
    Local,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stop {
    thread_id: String,
    subagent_id: String,
    environment_id: Option<Environment>,
}

impl Stop {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        if self.subagent_id.trim().is_empty() || self.subagent_id.chars().any(char::is_control) {
            return Err("Provide the running Claude coordinator's subagentId.".into());
        }
        let thread_id = self.thread_id.trim();
        let target = if thread_id == parent.id() {
            parent.clone()
        } else {
            tasks::child(parent, thread_id)
                .or_else(|_| independent::find(parent, thread_id, false))?
        };
        if parent.read_open(|thread| thread.permits_tools(key) && thread.open() && !is_plan(thread))
            != Some(true)
        {
            return Err(STALE.into());
        }
        target.stop_workflow(self.subagent_id.trim(), thread_id != parent.id())?;
        Ok(Reply::Tool(json!({})))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workflow_write_requires_both_running_and_selected_modes_at_the_policy_ceiling() {
        let full = (Permissions::Bypass, InteractionMode::Default);
        let plan = (Permissions::Bypass, InteractionMode::Plan);
        let supervised = (Permissions::Manual, InteractionMode::Default);
        let policy = Policy::default();
        assert!(authorize(&policy, full, full, false).is_ok());
        for low in [
            plan,
            supervised,
            (Permissions::Plan, InteractionMode::Default),
        ] {
            assert!(authorize(&policy, low, low, true).is_ok());
            assert!(authorize(&policy, low, full, false).is_err());
            assert!(authorize(&policy, full, low, false).is_err());
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        let setting = json!({"schemaVersion":1,"organization":"Acme","limits":{"maxRuntimeMode":"approval-required"}});
        std::fs::write(file.path(), setting.to_string()).unwrap();
        let managed = Policy::check_file(file.path()).unwrap();
        assert!(authorize(&managed, supervised, supervised, false).is_ok());
        assert!(authorize(&managed, full, full, false).is_err());
    }
}
