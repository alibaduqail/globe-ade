//! Workflow cancellation has its own acknowledgement. It never takes the
//! pending-prompt slot or arms the timer that kills a nonresponsive process.
use super::{Runtime, Task, TaskId, bounded, claude};
use async_channel::{Receiver, Sender};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const NO_REPLY: &str = "Claude did not confirm the workflow stop. Check activity before retrying.";

pub(super) struct Request {
    task: TaskId,
    until: Instant,
    reply: Sender<Result<(), String>>,
}

pub struct WorkflowReceipt {
    until: Instant,
    reply: Receiver<Result<(), String>>,
}

impl WorkflowReceipt {
    pub fn wait(self) -> Result<(), String> {
        block_on(
            async {
                self.reply
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err(NO_REPLY.into()))
            }
            .or(async {
                Timer::at(self.until).await;
                Err(NO_REPLY.into())
            }),
        )
    }
}

impl Runtime {
    pub fn stop_workflow(&self, id: &str) -> Result<WorkflowReceipt, String> {
        let control = self
            .workflows
            .as_ref()
            .ok_or("This provider does not run Claude workflows.")?;
        let (reply, receiver) = bounded(1);
        let until = Instant::now() + Duration::from_secs(10);
        control
            .try_send(Request {
                task: TaskId::new(id),
                until,
                reply,
            })
            .map_err(|_| "The workflow control channel is unavailable.")?;
        Ok(WorkflowReceipt {
            until,
            reply: receiver,
        })
    }
}

#[derive(Default)]
pub(super) struct Pending(HashMap<String, Request>);

impl Pending {
    pub(super) fn prepare(
        &mut self,
        request: Request,
        tasks: &[Task],
        next_id: &mut impl FnMut() -> String,
    ) -> Option<String> {
        let now = Instant::now();
        self.0
            .retain(|_, old| !old.reply.is_closed() && old.until > now);
        if request.reply.is_closed() || request.until <= now {
            return None;
        }
        if !tasks.iter().any(|t| t.id == request.task && t.workflow) {
            let _ = request
                .reply
                .try_send(Err("That workflow is no longer active.".into()));
            return None;
        }
        if self.0.len() >= 8 || self.0.values().any(|old| old.task == request.task) {
            let _ = request
                .reply
                .try_send(Err("A workflow stop is already pending.".into()));
            return None;
        }
        let id = next_id();
        let line = claude::stop_task(&request.task, id.clone());
        self.0.insert(id, request);
        Some(line)
    }

    pub(super) fn answered(&mut self, line: &claude::Incoming) {
        if let Some(id) = line.answers()
            && let Some(request) = self.0.remove(id)
        {
            let _ = request.reply.try_send(if line.accepted() {
                Ok(())
            } else {
                Err("Claude declined the workflow stop.".into())
            });
        }
    }
}
