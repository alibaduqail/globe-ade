//! Follow only the delivery the script submitted, even if another message
//! finishes or the provider inserts an unprompted turn ahead of it.
use super::super::serve;
use super::{Engine, Reply, UNKNOWN};
use crate::thread::{State, Thread};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::session::{ItemContent, Outcome, TurnState};
use serde::{Deserialize, Serialize};
use std::{os::unix::net::UnixStream, time::Duration};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub thread_id: String,
    pub run_id: String,
    pub status: RunStatus,
    pub reply: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Completed,
    Failed,
    Stopped,
    Waiting,
}

pub(super) fn finish(
    engine: &Engine,
    id: &str,
    change: &str,
    stream: &UnixStream,
) -> Result<Reply, String> {
    let handle = engine.thread(id).ok_or(UNKNOWN)?;
    // Subscribe first, so a completion between inspection and waiting is never missed.
    let pushes = handle.watch(None).ok_or(UNKNOWN)?.pushes;
    // The public run ID stays the host's UUID. Only the stored start receipt
    // includes the request fingerprint. Resolve it once before watching events.
    let start = handle.read(|thread| {
        let first = thread.record().deliveries.first()?;
        let id = super::SupervisedId::from_delivery(&first.id)?;
        (id.command.strip_prefix(super::LOCAL_START) == Some(change)).then(|| first.id.clone())
    });
    let result = async {
        loop {
            if let Some(mut done) = handle.read(|t| outcome(t, start.as_deref().unwrap_or(change)))
            {
                done.run_id = change.to_owned();
                return Ok(Reply::Finished(done));
            }
            pushes.recv().await.map_err(|_| UNKNOWN.to_owned())?;
        }
    };
    let disconnected = async {
        loop {
            Timer::after(Duration::from_secs(2)).await;
            if !serve::there(stream) {
                return Err(UNKNOWN.to_owned());
            }
        }
    };
    block_on(result.or(disconnected))
}

pub(super) fn outcome(thread: &Thread, change: &str) -> Option<RunResult> {
    let record = thread.record();
    let index = record
        .deliveries
        .iter()
        .rev()
        .find(|d| d.id == change)
        .and_then(|d| d.turn);
    let turn = index.and_then(|n| record.session.turns().get(n));
    let result = |status, reply, error| RunResult {
        thread_id: record.id.clone(),
        run_id: change.to_owned(),
        status,
        reply,
        error,
    };
    if let Some(turn) = turn
        && let TurnState::Finished(outcome) = &turn.state
    {
        return Some(match outcome {
            Outcome::Completed if thread.saving_reply() == index => return None,
            Outcome::Completed => {
                let words: Vec<_> = turn
                    .items
                    .iter()
                    .filter_map(|item| match &item.content {
                        ItemContent::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                result(
                    RunStatus::Completed,
                    (!words.is_empty()).then(|| words.join("\n")),
                    None,
                )
            }
            Outcome::Interrupted => result(RunStatus::Stopped, None, turn.reason.clone()),
            Outcome::Failed { errors } => result(RunStatus::Failed, None, Some(errors.join("\n"))),
            Outcome::Abandoned => result(
                RunStatus::Failed,
                None,
                turn.reason
                    .clone()
                    .or_else(|| Some("The agent exited before completing the turn.".into())),
            ),
        });
    }
    let queue = thread.queue();
    if turn.is_none() && !queue.prompts().any(|(id, _)| id == Some(change)) {
        return Some(result(
            RunStatus::Stopped,
            None,
            Some("The queued message was removed before delivery.".into()),
        ));
    }
    if thread.state() == State::Waiting || (turn.is_none() && queue.paused()) {
        return Some(result(RunStatus::Waiting, None, None));
    }
    None
}
