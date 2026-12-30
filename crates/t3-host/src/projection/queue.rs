use super::{Rows, Shared, Thread, Value, json, operations};
use globe_engine::thread::Message;

pub(super) struct Queued {
    run: String,
    sent: operations::SentMessage,
    prompt: Message,
    held: bool,
    position: Option<usize>,
}

pub(super) fn read(thread: &Thread, shared: Option<&Shared>) -> Vec<Queued> {
    let Some(shared) = shared.filter(|s| s.access.operate) else {
        return Vec::new();
    };
    let queue = thread.queue();
    if queue.is_empty() || !shared.engine.can_read_direct_queue(thread) {
        return Vec::new();
    }
    let visible = operations::queue::visible(queue, &shared.project);
    // Positions describe an entirely shared queue. A partial list must not
    // reveal where a private entry is or offer to move anything past it.
    let complete = queue.len() == visible.len();
    visible
        .into_iter()
        .enumerate()
        .map(|(index, entry)| Queued {
            run: entry.run.to_owned(),
            sent: entry.sent,
            prompt: entry.prompt.clone(),
            held: queue.paused(),
            position: complete.then_some(index + 1),
        })
        .collect()
}

pub(super) fn project(rows: &mut Rows, app: &Value, count: usize, queued: Vec<Queued>) {
    for (index, queued) in queued.into_iter().enumerate() {
        if rows.wants("runs") {
            rows.runs.push(json!({
                "id":queued.run, "threadId":app["id"], "ordinal":count + index + 1,
                "providerInstanceId":app["providerInstanceId"], "modelSelection":app["modelSelection"],
                "providerThreadId":null, "userMessageId":queued.sent.id, "rootNodeId":null,
                "activeAttemptId":null, "status":"queued", "queuePosition":queued.position,
                "explicitQueue":true, "queueHeld":queued.held, "requestedAt":app["updatedAt"],
                "startedAt":null,"completedAt":null,"checkpointId":null,"contextHandoffId":null
            }));
        }
        if rows.wants("messages") {
            rows.messages.push(json!({
                "id":queued.sent.id,"threadId":app["id"],"runId":queued.run,"nodeId":null,
                "role":"user","text":queued.prompt.text,"streaming":false,
                "attachments":queued.sent.images,
                "createdBy":"user","creationSource":"server",
                "createdAt":app["updatedAt"],"updatedAt":app["updatedAt"]
            }));
        }
    }
}
