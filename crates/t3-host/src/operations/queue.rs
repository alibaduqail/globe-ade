//! Only a direct, project-scoped submission can be managed by a direct peer.
//! An identifier alone cannot turn a local draft into a shared message.
use super::{
    Fault, Rejection, SentMessage, Shared, Space, SupervisedId, check_prompt, identity, rejection,
};
use globe_engine::thread::{Message, Queue, QueueChange};
use serde::Deserialize;
use serde_json::Value;

fn sent(project: &str, delivery: Option<&str>) -> Option<SentMessage> {
    let id = SupervisedId::from_delivery(delivery?)?;
    let message = id.message?;
    (!id.launch
        && id.launched_by.is_none()
        && id.project == project
        && !super::reserved(&id.command)
        && !super::reserved(&message))
    .then_some(SentMessage {
        id: message,
        images: id.images,
    })
}

pub(crate) struct Entry<'a> {
    number: usize,
    pub run: &'a str,
    pub sent: SentMessage,
    pub prompt: &'a Message,
}

/// Use the same complete messages for projection and for decisions under the queue lock.
pub(crate) fn visible<'a>(queue: &'a Queue, project: &str) -> Vec<Entry<'a>> {
    let mut visible = Vec::new();
    let mut remaining = 512 * 1024usize;
    for (number, run, delivery, prompt) in queue.pending_entries() {
        let Some(sent) = sent(project, delivery) else {
            continue;
        };
        if visible.len() == 80 || prompt.text.len() > remaining {
            break;
        }
        let files = super::projection::receipts(&sent, &prompt.pictures, true);
        if files.len() != prompt.pictures.len() || files.into_iter().ne(&sent.images) {
            continue;
        }
        remaining -= prompt.text.len();
        visible.push(Entry {
            number,
            run,
            sent,
            prompt,
        });
    }
    visible
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase", deny_unknown_fields)]
enum Change {
    #[serde(rename = "queued-run.edit")]
    Edit {
        run_id: String,
        text: String,
        attachments: Option<Vec<Value>>,
    },
    #[serde(rename = "queued-run.cancel")]
    Cancel { run_id: String },
    #[serde(rename = "queued-run.start")]
    Start { run_id: String },
    #[serde(rename = "queued-run.reorder")]
    Move {
        run_id: String,
        before_run_id: Value,
    },
    #[serde(rename = "queued-message.promote-to-steer")]
    Promote {
        queued_run_id: String,
        target_run_id: String,
    },
}

pub(super) fn supports(payload: &Value) -> bool {
    matches!(
        payload["type"].as_str(),
        Some(
            "queued-run.edit"
                | "queued-run.start"
                | "queued-run.cancel"
                | "queued-run.reorder"
                | "queued-message.promote-to-steer"
        )
    )
}

pub(super) fn dispatch(shared: &Shared, space: &Space, mut payload: Value) -> Result<(), Fault> {
    let fields = payload.as_object_mut().ok_or(Fault::Invalid)?;
    let mut take = |key| {
        let Some(Value::String(id)) = fields.remove(key) else {
            return Err(Fault::Invalid);
        };
        identity(&id)?;
        Ok(id)
    };
    take("commandId")?;
    let thread = take("threadId")?;
    if fields.get("attachments").is_some_and(Value::is_null) {
        return Err(Fault::Invalid);
    }
    let change: Change = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    match &change {
        Change::Edit {
            run_id,
            text,
            attachments,
        } => {
            identity(run_id)?;
            check_prompt(text, &[])?;
            if attachments
                .as_ref()
                .is_some_and(|files| files.len() > globe_core::session::attachments::MAX_FILES)
            {
                return Err(Fault::Invalid);
            }
        }
        Change::Move {
            run_id,
            before_run_id,
        } => {
            identity(run_id)?;
            if !before_run_id.is_null() {
                identity(before_run_id.as_str().ok_or(Fault::Invalid)?)?;
            }
        }
        Change::Cancel { run_id } | Change::Start { run_id } => identity(run_id)?,
        Change::Promote {
            queued_run_id,
            target_run_id,
        } => {
            identity(queued_run_id)?;
            identity(target_run_id)?;
        }
    }
    let handle = shared.engine.thread(&thread).ok_or(Fault::Missing)?;
    if let Change::Promote { target_run_id, .. } = &change
        && handle.read_open(|current| {
            super::projection::visible(current, space)
                && shared.engine.live_steering(current)
                && super::running(current)
                    .is_some_and(|turn| current.record().run_id(turn) == *target_run_id)
        }) != Some(true)
    {
        return Err(Fault::Stale);
    }
    handle
        .change_direct_queue(space, |thread| {
            let queue = thread.queue();
            let entries = visible(queue, &shared.project);
            let find = |run: &str| {
                entries
                    .iter()
                    .find(|entry| entry.run == run)
                    .ok_or(Rejection::TurnEnded)
            };
            let locate = |run: &str| find(run).map(|entry| entry.number);
            if matches!(
                change,
                Change::Move { .. } | Change::Promote { .. } | Change::Start { .. }
            ) && entries.len() != queue.len()
            {
                return Err(Rejection::Busy);
            }
            match change {
                Change::Edit {
                    run_id,
                    text,
                    attachments,
                } => {
                    let entry = find(&run_id)?;
                    if let Some(files) = attachments
                        && Value::Array(files) != serde_json::json!(entry.sent.images)
                    {
                        return Err(Rejection::Invalid(
                            "Editing text must preserve queued files.",
                        ));
                    }
                    Ok((entry.number, QueueChange::Edit(text)))
                }
                Change::Cancel { run_id } => Ok((locate(&run_id)?, QueueChange::Cancel)),
                Change::Start { run_id } => {
                    let number = locate(&run_id)?;
                    if !queue.paused()
                        || queue.pending_entries().next().map(|row| row.0) != Some(number)
                    {
                        return Err(Rejection::TurnEnded);
                    }
                    Ok((number, QueueChange::Start))
                }
                Change::Move {
                    run_id,
                    before_run_id,
                } => {
                    let before = before_run_id.as_str().map(locate).transpose()?;
                    Ok((locate(&run_id)?, QueueChange::MoveBefore(before)))
                }
                Change::Promote {
                    queued_run_id,
                    target_run_id,
                } => {
                    let number = locate(&queued_run_id)?;
                    if queue.pending_entries().next().map(|row| row.0) != Some(number)
                        || queue.live_turn().is_none()
                    {
                        return Err(Rejection::TurnEnded);
                    }
                    Ok((number, QueueChange::Steer(target_run_id)))
                }
            }
        })
        .map_err(rejection)
}
