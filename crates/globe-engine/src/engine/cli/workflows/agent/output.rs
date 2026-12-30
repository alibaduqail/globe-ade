use super::super::run::mcp_kind as kind;
use super::*;

pub(super) fn delivery(signal: SignalResult) -> Value {
    let mut result = json!({"delivery":signal.delivery});
    if signal.already_delivered {
        result["alreadyDelivered"] = Value::Bool(true);
    }
    result
}

pub(super) fn question(q: Question) -> Value {
    let mut value = json!({
        "runId":q.run_id,"name":q.name,"request":q.request,
        "askedAt":q.asked_at,"thread":q.thread
    });
    if let Some(kind) = q.kind {
        value["kind"] = Value::String(kind);
    }
    value
}

pub(super) fn run(book: &Book, entry: &Entry, full: bool) -> Value {
    let run = entry.summary(full);
    let parent_step = entry.parent_run_id.as_ref().and_then(|parent| {
        entry
            .key
            .as_deref()?
            .strip_prefix(&format!("invoke:{parent}:"))
    });
    let mut value = json!({
        "runId":run.run_id,"workflow":run.workflow,"version":run.version,"title":run.title,
        "status":run.status,"detail":run.detail,"result":run.result,"pauses":run.pauses,
        "retired":book.definition(&run.workflow,Some(run.version)).is_err(),"resumesAt":null,
        "parentRunId":run.parent_run_id,"parentStep":parent_step,
        "startedAt":run.started_at,"updatedAt":run.updated_at,"endedAt":run.ended_at
    });
    if !full && let Some(step) = run.progress.step {
        value["progress"] = json!({
            "done":run.progress.done, "failed":run.progress.failed,
            "step":{"name":step.name,"kind":kind(&step.kind),"status":step.status,"startedAt":step.started_at}
        });
    }
    if !run.tags.is_empty() {
        value["tags"] = json!(run.tags);
    }
    if let Some(subject) = run.subject {
        value["subject"] = if definition::web_address(&subject) {
            json!({"kind":"url","key":subject,"address":{"url":subject},"title":"","url":subject})
        } else {
            json!({"kind":"thread","key":subject,"address":{"threadId":subject},"title":"","url":null})
        };
    }
    value
}

pub(super) fn detail(book: &Book, entry: &Entry) -> Value {
    let steps: Vec<_> = entry
        .steps
        .iter()
        .filter(|s| s.visible())
        .map(|step| {
            let mut value = json!({
                "name":step.name,"kind":kind(&step.kind),"status":step.status,"attempts":step.attempts,
                "detail":step.detail,"threadId":step.thread_id,"environmentId":null,
                "result":step.result,"said":null,"startedAt":step.started_at,"endedAt":step.ended_at
            });
            if let Some(id) = &step.child_run_id {
                value["childRunId"] = json!(id);
            }
            value
        })
        .collect();
    let questions: Vec<_> = entry.question().into_iter().map(question).collect();
    let mut result = json!({"run":run(book,entry,true),"steps":steps,"questions":questions});
    let children: Vec<_> = book
        .runs
        .iter()
        .filter(|child| {
            child.actor == entry.actor && child.parent_run_id.as_ref() == Some(&entry.run_id)
        })
        .map(|child| run(book, child, false))
        .collect();
    if !children.is_empty() {
        result["children"] = Value::Array(children);
    }
    result
}
