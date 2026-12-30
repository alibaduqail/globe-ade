//! Both the widget file and the visibility of its writers affect the phone's list.
#[cfg(test)]
mod tests;

use super::{Reply, Subscription};
use crate::{Fault, Shared, ids, operations};
use async_channel::Receiver;
use async_io::Timer;
use futures_lite::{FutureExt, stream};
use globe_engine::engine::cli::schedules::{Destination, State as TaskState, Status, Task};
use globe_engine::engine::{ListChange, Listed};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc, time::Duration};

#[derive(Clone, Copy)]
pub(super) enum Change {
    Edit,
    Delete,
    RunTask,
}

pub(super) async fn change(
    shared: &Shared,
    change: Change,
    payload: Value,
) -> Result<Value, Fault> {
    if shared.guest || !shared.access.operate {
        return Err(Fault::Denied);
    }
    let engine = shared.engine.clone();
    let project = shared.project.clone();
    shared
        .reads
        .perform(move |stop| {
            match change {
                Change::RunTask => {
                    let id = payload["id"].as_str().ok_or(Fault::Invalid)?;
                    if payload.as_object().is_none_or(|o| o.len() != 1)
                        || uuid::Uuid::try_parse(id).is_err()
                    {
                        return Err(Fault::Invalid);
                    }
                    let task = engine
                        .run_widget_task(&project, id, || !stop.stopped())
                        .map_err(operations::rejection)?;
                    return task_result(&task);
                }
                Change::Edit => engine.edit_home_widget(&project, payload),
                Change::Delete => {
                    let id = payload["id"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or(Fault::Invalid)?;
                    engine.delete_home_widget(&project, id)
                }
            }
            .map_err(|_| Fault::Unavailable)
        })
        .await
}

// RunNow requires a task row. Keep saved instructions and failure details private.
fn task_result(task: &Task) -> Result<Value, Fault> {
    let run = task.history.first().ok_or(Fault::Unknown)?;
    let stamp = |ms| {
        jiff::Timestamp::from_millisecond(ms)
            .ok()
            .map(|t| format!("{t:.3}"))
    };
    let created = task.created_ms.and_then(stamp).ok_or(Fault::Unknown)?;
    let spec = &task.spec;
    let (thread, plan) = match &spec.destination {
        Destination::New { plan, .. } => (None, *plan),
        Destination::Thread { thread } => (Some(thread), false),
    };
    let next = match task.state {
        TaskState::Active { next_ms } => stamp(next_ms),
        _ => None,
    };
    let title = if globe_core::portable::shareable_text(&spec.title) {
        &spec.title
    } else {
        "Private task"
    };
    Ok(json!({"task":{
        "id":task.id,"title":title,"prompt":"Private prompt","enabled":next.is_some(),
        "schedule":spec.schedule.wire(),"projectId":spec.project,"threadId":thread,
        "sendMode":"queue","workspaceStrategy":{"type":"root"},
        "modelSelection":ids::model(&spec.model),"runtimeMode":"approval-required",
        "interactionMode":if plan {"plan"} else {"default"},"createdBy":"user","creationSource":"server",
        "createdAt":created,"updatedAt":stamp(run.started_ms),"nextRunAt":next,
        "lastRunAt":stamp(run.started_ms),"lastRunStatus":"succeeded","lastRunError":null,
        "lastRunQueued":run.status == Status::Queued,
        "lastRunInProgress":run.status.active() && run.status != Status::Queued,
        "runCount":task.history.len()
    }}))
}

struct Watch {
    widgets: Receiver<()>,
    threads: Receiver<ListChange>,
    visible: HashSet<String>,
}

// Track transitions only. The engine authorizes each writer again when it reads the list.
fn listed(row: &Listed, project: &str) -> bool {
    row.space == project && row.visible_to_peers
}

impl Watch {
    fn new(shared: &Shared) -> Self {
        let watch = shared.engine.watch_threads();
        Self {
            widgets: shared.engine.watch_home_widgets(),
            threads: watch.changes,
            visible: watch
                .threads
                .into_iter()
                .filter(|row| listed(row, &shared.project))
                .map(|row| row.id)
                .collect(),
        }
    }

    async fn changed(&mut self, project: &str) -> Option<()> {
        async { self.widgets.recv().await.ok() }
            .or(async {
                loop {
                    let changed = match self.threads.recv().await.ok()? {
                        ListChange::Thread(row) if listed(&row, project) => {
                            self.visible.insert(row.id)
                        }
                        ListChange::Thread(row) => self.visible.remove(&row.id),
                        ListChange::ThreadRemoved(id) => self.visible.remove(&id),
                        _ => false,
                    };
                    if changed {
                        return Some(());
                    }
                }
            })
            .await
    }
}

pub(crate) async fn list(shared: &Shared) -> Result<Value, Fault> {
    // One notification wakes every peer, but the listener has only three I/O slots.
    let mut delays = [10, 20, 40, 80, 160, 320].into_iter();
    loop {
        let engine = shared.engine.clone();
        let project = shared.project.clone();
        let result = shared
            .reads
            .perform(move |_| {
                engine
                    .home_widgets(&project)
                    .map_err(|_| Fault::Unavailable)
            })
            .await;
        if let (Err(Fault::Busy), Some(delay)) = (&result, delays.next()) {
            Timer::after(Duration::from_millis(delay)).await;
        } else {
            return result;
        }
    }
}

// Every saved change advances updatedAt. Keep only versions while waiting for an Ack.
fn versions(snapshot: &Value) -> Vec<(Value, Value)> {
    snapshot["widgets"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|widget| (widget["id"].clone(), widget["updatedAt"].clone()))
        .collect()
}

pub(super) async fn subscribe(shared: Arc<Shared>) -> Result<Reply, Fault> {
    if shared.guest {
        return Err(Fault::Denied);
    }
    let watch = Watch::new(&shared);
    let initial = list(&shared).await?;
    let changes = stream::unfold((watch, versions(&initial)), move |(mut watch, previous)| {
        let shared = shared.clone();
        async move {
            loop {
                watch.changed(&shared.project).await?;
                let snapshot = match list(&shared).await {
                    Ok(snapshot) => snapshot,
                    Err(error) => return Some((Err(error), (watch, previous))),
                };
                let next = versions(&snapshot);
                if next != previous {
                    return Some((Ok(snapshot), (watch, next)));
                }
            }
        }
    });
    Ok(Reply::Watch(
        Subscription::home_widgets(changes),
        vec![initial],
    ))
}
