//! Only the desktop holds the proposed palette. A local click returns a review
//! ID to this host so it can check the calling turn again before committing.
mod access;
pub mod appearance;
mod input;
mod layout;
mod project;

use super::{DesktopAction, Reply, ThreadHandle, desktop};
use crate::engine::{link::Down, serve};
use access::Access;
use globe_core::policy;
pub use input::{Appearance, File, Id, ROLES, Read, Set, TOKENS};
pub use layout::{Layout, ROW_ITEMS};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{os::unix::net::UnixStream, time::Duration};

const STALE: &str = "This theme request needs a live local agent turn.";

#[derive(Serialize, Deserialize)]
pub enum Action {
    Read(Read),
    Review(Box<Set>),
    Apply { review: String },
}

fn caller(
    parent: &ThreadHandle,
    key: &str,
    peer: Option<&UnixStream>,
    access: Access,
) -> Result<(u64, usize), String> {
    if !peer.is_some_and(serve::there) {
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
                || (matches!(access, Access::Write) && record.delegation().is_some())
            {
                return Err(STALE.into());
            }
            access.check(
                policy::current(),
                (record.permissions, record.interaction),
                thread.agent_modes().ok_or(STALE)?,
            )?;
            parent
                .engine
                .catalog()
                .check_policy(thread.active_choice())?;
            Ok((thread.agent().ok_or(STALE)?, record.turn_count()))
        })
        .ok_or(STALE)?
}

impl Read {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let turn = caller(parent, key, peer, Access::Read)?;
        let result = desktop::private(
            parent,
            key,
            peer,
            DesktopAction::Theme(Action::Read(self)),
            Duration::from_secs(10),
        )?;
        if caller(parent, key, peer, Access::Read)? != turn {
            return Err(STALE.into());
        }
        Ok(result)
    }
}

impl Set {
    pub(super) fn run(
        self: Box<Self>,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let turn = caller(parent, key, peer, Access::Write)?;
        let approval = desktop::private(
            parent,
            key,
            peer,
            DesktopAction::Theme(Action::Review(self)),
            Duration::from_secs(300),
        )?;
        let Reply::Tool(Value::String(review)) = approval else {
            return Err("The theme change was not approved.".into());
        };
        let result = caller(parent, key, peer, Access::Write).and_then(|now| {
            if now != turn {
                return Err(STALE.into());
            }
            desktop::private(
                parent,
                key,
                peer,
                DesktopAction::Theme(Action::Apply {
                    review: review.clone(),
                }),
                Duration::from_secs(20),
            )
        });
        if result.is_err() {
            parent.engine.tell_linked(|| Down::DesktopTool {
                id: review,
                thread: parent.id().to_owned(),
                action: DesktopAction::Cancel,
            });
        }
        result
    }
}
