use super::{DEFAULT_WAIT_MS, INVALID, MAX_WAIT_MS, MISSING, Reply, error, read, threads};
use crate::{Fault, Shared, ids, operations, projection};
use async_io::Timer;
use futures_lite::FutureExt;
use globe_core::session::{Ask, Outcome, TurnState};
use globe_engine::{
    engine::{Rejection, Space, SupervisedId, ThreadHandle},
    history::Delivered,
    thread::QueueChange,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(super) fn queued_id(thread: &str, message: &str) -> String {
    format!("orbit:{thread}:queued:{message}")
}

// The native queue also contains local composer messages. Only project the
// supervised submissions that went through the MCP dispatch path.
fn message_id(shared: &Shared, delivery: Option<&str>) -> Option<String> {
    let id = SupervisedId::from_delivery(delivery?)?;
    if id.launch
        || id.project != shared.project
        || !id.command.starts_with("mcp:")
        || id.launched_by.as_deref().is_some_and(|owner| {
            shared.grant.as_ref().is_none_or(|grant| {
                !grant.allows_attachments() || grant.session.draft_owner() != Some(owner)
            })
        })
    {
        return None;
    }
    id.message.filter(|message| message.starts_with("mcp:"))
}

pub(super) fn queue(shared: &Shared, space: &Space, id: &str, args: &Value) -> Reply {
    let handle = shared.engine.thread(id).ok_or(MISSING)?;
    if !matches!(args["action"].as_str(), Some("list" | "read")) {
        return change_queue(shared, space, &handle, args);
    }
    let single = args["action"] == "read";
    let wanted = args["queuedRunId"].as_str();
    if single != wanted.is_some() {
        return Err(INVALID);
    }
    let cursor = if single {
        0
    } else {
        args["cursor"].as_u64().unwrap_or(0) as usize
    };
    let limit = if single {
        1
    } else {
        args["limit"].as_u64().unwrap_or(20).min(100) as usize
    };
    let chars = if single { 16_000 } else { 1_000 };
    let entries = handle
        .read_open(|thread| {
            if !projection::visible(thread, space) || !thread.supervised() {
                return None;
            }
            Some(
                thread
                    .queue()
                    .pending_entries()
                    .filter_map(|(_, _, delivery, prompt)| {
                        let run = queued_id(id, &message_id(shared, delivery)?);
                        if wanted.is_some_and(|key| key != run) {
                            return None;
                        }
                        let end = prompt
                            .text
                            .floor_char_boundary(prompt.text.len().min(chars * 4));
                        Some((run, prompt.text[..end].to_owned(), end < prompt.text.len()))
                    })
                    .skip(cursor)
                    .take(limit + 1)
                    .collect::<Vec<_>>(),
            )
        })
        .flatten()
        .ok_or(MISSING)?;
    let mut items = Vec::new();
    let mut bytes = 0;
    let mut next = None;
    for (run, body, clipped) in entries {
        let body = read::redact(&body);
        let (text, more) = read::text_page(&body, 0, chars);
        let item = json!({"queuedRunId":run,"text":text,"truncated":clipped || more.is_some()});
        if single {
            return Ok(item);
        }
        bytes += serde_json::to_vec(&item).map_err(|_| INVALID)?.len();
        if items.len() == limit || bytes > 30_000 {
            next = Some(cursor + items.len());
            break;
        }
        items.push(item);
    }
    if single {
        return Err(MISSING);
    }
    Ok(json!({"items":items,"nextCursor":next}))
}

fn change_queue(shared: &Shared, space: &Space, handle: &ThreadHandle, args: &Value) -> Reply {
    if !shared.access.operate {
        return Err(super::DENIED);
    }
    let run = args["queuedRunId"].as_str().ok_or(INVALID)?;
    let action = args["action"].as_str().ok_or(INVALID)?;
    let invalid = || Rejection::Invalid("Invalid queue action.");
    handle
        .change_supervised_queue(space, |queue| {
            let locate = |run: &str| {
                queue
                    .pending_entries()
                    .find_map(|(n, _, delivery, _)| {
                        let message = message_id(shared, delivery)?;
                        (queued_id(handle.id(), &message) == run).then_some(n)
                    })
                    .ok_or(Rejection::NotFound)
            };
            let number = locate(run)?;
            let change = match action {
                "edit" => QueueChange::Edit(args["text"].as_str().ok_or_else(invalid)?.to_owned()),
                "cancel" => QueueChange::Cancel,
                "reorder" => {
                    // A remote reorder must never change the priority of a hidden local prompt.
                    if queue
                        .pending_entries()
                        .any(|(_, _, delivery, _)| message_id(shared, delivery).is_none())
                    {
                        return Err(Rejection::Busy);
                    }
                    QueueChange::MoveBefore(match args.get("beforeRunId") {
                        Some(Value::Null) => None,
                        Some(Value::String(before)) => Some(locate(before)?),
                        _ => return Err(invalid()),
                    })
                }
                "promote_to_steer" => {
                    QueueChange::Steer(args["targetRunId"].as_str().ok_or_else(invalid)?.to_owned())
                }
                _ => return Err(invalid()),
            };
            Ok((number, change))
        })
        .map_err(|reason| error(operations::rejection(reason)))?;
    Ok(json!({"threadId":handle.id(),"queuedRunId":run}))
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Control,
    Wait { settle: bool, until_output: bool },
}

pub(super) fn status(shared: &Shared, space: &Space, handle: &ThreadHandle, run: &str) -> Reply {
    progress(shared, space, handle, run, Mode::Control).map(|(state, _)| state)
}

fn progress(
    shared: &Shared,
    space: &Space,
    handle: &ThreadHandle,
    run: &str,
    mode: Mode,
) -> Result<(Value, bool), &'static str> {
    let settle = matches!(mode, Mode::Wait { settle: true, .. });
    let until_output = matches!(
        mode,
        Mode::Wait {
            until_output: true,
            ..
        }
    );
    let thread = handle.id();
    let message = run.strip_prefix(&format!("orbit:{thread}:queued:"));
    if message.is_some_and(|message| !shared.access.operate || !message.starts_with("mcp:")) {
        return Err(MISSING);
    }
    // The completion turn and the absence of any more work must be observed
    // together. A delegate can finish and start another turn between reads.
    handle
        .read_open(|current| {
            if !projection::visible(current, space) || (message.is_some() && !current.supervised())
            {
                return None;
            }
            let record = current.record();
            let last = record.turn_count().checked_sub(1)?;
            let latest = record.run_id(last);
            let display = current.display_state();
            let latest_status = match projection::run_status(display)? {
                // A detached task can keep a stopped or failed turn in Background.
                "completed" => match record.session.turns().get(last).map(|turn| &turn.state) {
                    Some(TurnState::Finished(Outcome::Interrupted)) => "interrupted",
                    Some(TurnState::Finished(Outcome::Abandoned | Outcome::Failed { .. })) => {
                        "failed"
                    }
                    _ => "completed",
                },
                other => other,
            };
            let target = match message {
                None => Some(run.to_owned()),
                Some(message)
                    if current
                        .queue()
                        .prompts()
                        .any(|(id, _)| message_id(shared, id).as_deref() == Some(message)) =>
                {
                    None
                }
                Some(message) => {
                    let receipt = threads::delivery(current, message).filter(|receipt| {
                        receipt.asked == Delivered::Queued
                            && message_id(shared, Some(&receipt.id)).as_deref() == Some(message)
                    })?;
                    if receipt.cancelled {
                        let mut state = json!({"threadId":thread,"runId":run,"status":"cancelled"});
                        if settle {
                            state["resultRun"] = json!({"runId":run,"status":"cancelled"});
                        }
                        return Some((state, false));
                    }
                    Some(record.run_id(receipt.turn?))
                }
            };
            let status = match target.as_deref() {
                None => "queued",
                Some(target) if target == latest => latest_status,
                Some(target) => {
                    let index = record.turn_for_run(target)?;
                    match record.session.turns().get(index)?.state {
                        TurnState::Queued => "queued",
                        TurnState::Running { .. } => "running",
                        TurnState::Finished(Outcome::Completed) => "completed",
                        TurnState::Finished(Outcome::Interrupted) => "interrupted",
                        TurnState::Finished(Outcome::Abandoned | Outcome::Failed { .. }) => {
                            "failed"
                        }
                    }
                }
            };
            // Interrupt and force-stop need the live turn. A wait must keep
            // the caller's queue receipt valid across delivery and retries.
            let returned = if mode == Mode::Control {
                target.as_deref().unwrap_or(run)
            } else {
                run
            };
            let mut state = json!({"threadId":thread,"runId":returned,"status":status});
            // The project can be shared with multiple operators. Knowing a
            // launch run ID grants no access to another grant's output.
            let output = if mode != Mode::Control
                && shared.access.operate
                && message.is_none()
                && current.supervised()
            {
                shared
                    .gateway
                    .output_grant
                    .get()
                    .and_then(|grant| record.outside_output(record.turn_for_run(run)?, *grant))
            } else {
                None
            };
            let submitted = output.and_then(|o| o.json());
            if let Some(text) = submitted {
                state["output"] = serde_json::from_str(text).ok()?;
            }
            let owed =
                until_output && status == "completed" && output.is_some() && submitted.is_none();
            let waiting = status == "waiting" || ((settle || owed) && latest_status == "waiting");
            let pending = !waiting
                && (matches!(status, "running" | "queued" | "preparing" | "starting")
                    || (target.as_deref() == Some(latest.as_str())
                        && current.saving_reply() == Some(last))
                    || owed
                    || (settle && current.has_unsettled_work()));
            if shared.access.operate
                && waiting
                && operations::running(current) == Some(last)
                && let Some(request) = operations::actionable(current)
                && matches!(request.ask, Ask::Question { .. })
            {
                state["pendingQuestionRequestIds"] = json!([ids::live_request(&latest, request)]);
            }
            if settle && !waiting && !pending {
                state["resultRun"] = json!({"runId":latest,"status":latest_status});
            }
            Some((state, pending))
        })
        .flatten()
        .ok_or(MISSING)
}

pub(super) async fn wait(shared: &Shared, space: &Space, id: &str, args: &Value) -> Reply {
    let ms = args["timeoutMs"].as_u64().unwrap_or(DEFAULT_WAIT_MS);
    if ms > MAX_WAIT_MS {
        return Err(INVALID);
    }
    let deadline = Instant::now() + Duration::from_millis(ms);
    let handle = shared.engine.thread(id).ok_or(MISSING)?;
    let shell = threads::shell(shared, space, &handle).ok_or(MISSING)?;
    if shell["status"] == "idle" {
        if args.get("runId").is_some() {
            return Err(MISSING);
        }
        return Ok(json!({"threadId":id,"runId":null,"status":"idle","timedOut":false}));
    }
    let target = args["runId"]
        .as_str()
        .or_else(|| shell["latestRunId"].as_str())
        .ok_or(MISSING)?;
    let mode = Mode::Wait {
        settle: args["untilDelegatedWorkSettled"] == true,
        until_output: args["untilOutput"] == true,
    };
    let opened = handle.read_open(|thread| thread.record().opened()) == Some(true);
    if opened || shell["latestRunId"] == target {
        let (mut current, pending) = progress(shared, space, &handle, target, mode)?;
        if !pending || ms == 0 {
            current["timedOut"] = json!(pending);
            return Ok(current);
        }
    }
    if !opened {
        projection::open(shared, id)
            .or(async {
                Timer::at(deadline).await;
                Err(Fault::Unavailable)
            })
            .await
            .map_err(error)?;
    }
    // Each wait needs its own channel. Taking the desktop's wake can swallow
    // its notification, and subscribing after a read can miss the final reply.
    let updates = handle.watch(None).ok_or(MISSING)?.pushes;
    loop {
        if shared.space().as_ref() != Some(space) {
            return Err(MISSING);
        }
        let (mut current, pending) = progress(shared, space, &handle, target, mode)?;
        if !pending || Instant::now() >= deadline {
            current["timedOut"] = json!(pending);
            return Ok(current);
        }
        async { updates.recv().await.map(|_| ()).map_err(|_| MISSING) }
            .or(async {
                Timer::at(deadline).await;
                Ok(())
            })
            .await?;
    }
}
