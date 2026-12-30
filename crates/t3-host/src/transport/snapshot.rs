//! HTTP snapshots use the same visibility checks, projections, event log and
//! sequence as the socket. HTTP reads must not leave a subscription behind.
use super::{Error, Response};
use crate::{Access, Fault, Shared, projection};
use globe_engine::engine::{Space, ThreadHandle};
use serde_json::{Value, json};

const SHELL: &str = "/api/orchestration/shell";
const THREADS: &str = "/api/orchestration/threads/";
const MAX_TRANSCRIPT: usize = 50 * 1024 * 1024;

pub(super) fn route(path: &str) -> bool {
    path == "/api/projects" || path.split('?').next() == Some(SHELL) || path.starts_with(THREADS)
}

pub(super) async fn read(shared: &Shared, path: &str) -> Result<Response, Error> {
    let space = shared.space().ok_or(Error::Forbidden)?;
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    if path == "/api/projects" {
        let mut project = projection::project_for(&space, shared)
            .await
            .map_err(|_| Error::Busy)?;
        project["deletedAt"] = Value::Null;
        return Ok(Response::Json(
            json!({"updatedAt":project["updatedAt"],"projects":[project]}),
        ));
    }
    if path == SHELL {
        // A full replacement is always safe, including when the client
        // supplies a resume cursor from an earlier connection.
        if !query.is_empty()
            && !query.split('&').all(|pair| {
                pair.split_once('=').is_some_and(|(key, _)| {
                    matches!(
                        key,
                        "resumeFrom"
                            | "eventLogId"
                            | "omitIdleSubagents"
                            | "omitOlderSettled"
                            | "compactShell"
                            | "compactIds"
                    )
                })
            })
        {
            return Err(Error::Bad);
        }
        let threads = shared
            .engine
            .project_threads(&space)
            .iter()
            .filter_map(|handle| projection::shell_for(handle, &space, Some(shared)))
            .collect();
        return Ok(Response::Json(
            projection::shell_snapshot(shared, &space, threads)
                .await
                .map_err(|_| Error::Busy)?,
        ));
    }
    let tail = path.strip_prefix(THREADS).ok_or(Error::Missing)?;
    let (id, view) = tail.split_once('/').unwrap_or((tail, ""));
    if id.is_empty()
        || id.len() > 1024
        || !matches!(view, "" | "transcript" | "bounded" | "history")
    {
        return Err(Error::Missing);
    }
    let mut cursor = None;
    if !query.is_empty() {
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or(Error::Bad)?;
            match (view, key) {
                (
                    "bounded" | "history",
                    "deferWork" | "deferTurns" | "dedupeBodies" | "compactIds"
                    | "compactItemBodies",
                ) => {}
                ("bounded", "compactTurnItems" | "pruneOffWindowMessages" | "historyGap") => {}
                ("history", "cursor") if cursor.is_none() => cursor = Some(value),
                ("history", "view" | "throughEntryId" | "throughStart" | "detach") => {}
                _ => return Err(Error::Bad),
            }
        }
    }
    let (space, handle) = projection::open(shared, id)
        .await
        .map_err(|_| Error::ThreadMissing)?;
    if view == "history" {
        let cursor = cursor.ok_or(Error::Invalid("invalid_history_cursor"))?;
        return projection::history(shared, &handle, &space, cursor)
            .map(Response::Json)
            .map_err(|error| match error {
                Fault::Invalid => Error::Invalid("invalid_history_cursor"),
                _ => Error::ThreadMissing,
            });
    }
    if view == "transcript" {
        return transcript(&handle, &space, shared.access, MAX_TRANSCRIPT).map(Response::Encoded);
    }
    let mut snapshot = projection::snapshot(shared, &handle, &space, view == "bounded")
        .map_err(|_| Error::ThreadMissing)?;
    snapshot["eventLogId"] = json!(shared.environment);
    Ok(Response::Json(snapshot))
}

fn transcript(
    handle: &ThreadHandle,
    space: &Space,
    access: Access,
    limit: usize,
) -> Result<String, Error> {
    let transcript =
        projection::transcript(handle, space, access, limit).map_err(|err| match err {
            Fault::Invalid => Error::Invalid("thread_transcript_too_large"),
            _ => Error::ThreadMissing,
        })?;
    super::encode(&transcript, limit).map_err(|_| Error::Invalid("thread_transcript_too_large"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use globe_engine::{engine::Engine, history::Record};

    #[test]
    fn a_transcript_over_the_wire_budget_is_rejected_without_clipping() {
        let engine = Engine::new(None);
        let space = Space {
            root: "/shared".into(),
            name: "Example".into(),
            symbol: "O".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        };
        let mut record = Record::new(space.root.clone());
        let answer = "☕\n\u{1}".repeat(120);
        record
            .session
            .import_exchange("Question".into(), answer.clone());
        let handle = engine.adopt(record, Default::default());
        let export = |bytes| transcript(&handle, &space, Access::default(), bytes);
        let Ok(body) = export(16 * 1024) else {
            panic!("missing transcript")
        };
        let json: Value = serde_json::from_str(&body).expect("valid transcript");
        assert_eq!(json["items"][1]["item"]["text"], answer);
        assert!(export(body.len()).is_ok());
        for amount in [1, body.len() - 1] {
            assert!(matches!(
                export(amount),
                Err(Error::Invalid("thread_transcript_too_large"))
            ));
        }
    }
}
