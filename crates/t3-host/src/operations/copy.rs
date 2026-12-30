use super::{Accepted, Fault, Shared, Space, projection, receipt};
use globe_core::portable::ThreadCopy;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    environment_id: String,
    project_id: String,
    copy: ThreadCopy,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Review {
    environment_id: String,
    project_id: String,
    thread_id: String,
}

impl Shared {
    pub(crate) fn permits_copy(&self) -> bool {
        self.access.operate && self.engine.can_import_copy()
    }
}

pub(crate) async fn review(shared: &Shared, space: Space, payload: Value) -> Result<Value, Fault> {
    if !shared.permits_copy() {
        return Err(Fault::Denied);
    }
    let request: Review = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    if request.environment_id != shared.environment || request.project_id != space.id() {
        return Err(Fault::Denied);
    }
    let (current, handle) = projection::open(shared, &request.thread_id).await?;
    if current != space {
        return Err(Fault::Stale);
    }
    let copy = shared
        .reads
        .perform(move |_| {
            handle
                .read_open(|thread| {
                    if !projection::visible(thread, &current) {
                        return Err(Fault::Missing);
                    }
                    if !thread.shares_history() {
                        return Err(Fault::Denied);
                    }
                    thread.portable_copy().map_err(|_| Fault::Unavailable)
                })
                .ok_or(Fault::Missing)?
        })
        .await?;
    if shared.space().as_ref() != Some(&space) {
        return Err(Fault::Stale);
    }
    Ok(json!({"threadId":request.thread_id, "copy":copy}))
}

pub(crate) async fn import(shared: &Shared, space: Space, payload: Value) -> Result<Value, Fault> {
    if !shared.permits_copy() {
        return Err(Fault::Denied);
    }
    let request: Request = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    if request.environment_id != shared.environment || request.project_id != space.id() {
        return Err(Fault::Denied);
    }
    let engine = shared.engine.clone();
    let project = space.clone();
    let (copy_id, pending) = shared
        .reads
        .perform(move |_| {
            let id = request
                .copy
                .copy_id(&request.project_id)
                .ok_or(Fault::Invalid)?;
            Ok((id, engine.import_copy(&project, request.copy)))
        })
        .await?;
    let Accepted::ThreadStarted(id) = receipt(pending).await? else {
        return Err(Fault::Unknown);
    };
    let handle = shared.engine.thread(&id).ok_or(Fault::Missing)?;
    if shared.space().as_ref() != Some(&space) || projection::shell(&handle, &space).is_none() {
        return Err(Fault::Missing);
    }
    Ok(json!({"copyId":copy_id, "threadId":id}))
}
