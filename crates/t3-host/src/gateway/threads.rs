use super::{INVALID, MISSING, Reply, error, read::redact};
use crate::{Shared, ids, projection};
use globe_engine::{
    engine::{Space, SupervisedId, ThreadHandle},
    thread::Thread,
};
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::HashSet};

pub(super) fn visible(shared: &Shared, thread: &Thread, space: &Space) -> bool {
    projection::visible(thread, space) || shared.outside_draft_owner(thread, space).is_some()
}

pub(super) fn shell(shared: &Shared, space: &Space, handle: &ThreadHandle) -> Option<Value> {
    projection::shell(handle, space).or_else(|| {
        projection::shell_for(handle, space, Some(shared)).filter(|row| row["status"] == "idle")
    })
}

pub(super) fn link(shared: &Shared, id: &str, title: &str) -> String {
    let mut label = String::new();
    for ch in redact(title)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
    {
        if "[]\\*_\x60~<&|$".contains(ch) {
            label.push('\\');
        }
        label.push(ch);
    }
    format!("[{label}](t3-thread://v2/{}/{id})", shared.environment)
}

pub(super) fn summary(shared: &Shared, space: &Space, handle: &ThreadHandle) -> Option<Value> {
    let mut shell = shell(shared, space, handle)?;
    let (supervised, parent, mcp) = handle.read_open(|thread| {
        if !visible(shared, thread, space) {
            return None;
        }
        let record = thread.record();
        let parent = record
            .parent()
            .map(|p| (p.thread.clone(), p.delegation.is_some()));
        let mcp = record
            .deliveries
            .first()
            .and_then(|delivery| SupervisedId::from_delivery(&delivery.id))
            .is_some_and(|delivery| delivery.launch && delivery.command.starts_with("mcp:"));
        Some((thread.supervised(), parent, mcp))
    })??;
    let parent = parent.filter(|(id, _)| {
        shared
            .engine
            .thread(id)
            .is_some_and(|h| h.read_open(|t| projection::visible(t, space)) == Some(true))
    });
    let mut row = json!({
        "threadId":handle.id(),"projectId":shared.project,"title":redact(shell["title"].as_str()?),
        "link":link(shared,handle.id(),shell["title"].as_str()?),
        "createdBy":if mcp {"agent"} else {"user"},"creationSource":if mcp {"mcp"} else {"server"},
        "status":shell["status"],"latestRunId":shell["latestRunId"],"activeRunId":shell["activeRunId"],
        "providerInstanceId":shell["providerInstanceId"],"model":shell["modelSelection"]["model"],
        "runtimeMode":shell["runtimeMode"],"interactionMode":shell["interactionMode"],
        "linkedPullRequest":null,"settled":false,"settledAt":null,"snoozed":false,"snoozedUntil":null,
        "pinned":!shell["pinnedAt"].is_null(),"waitingForInput":shell["status"]=="waiting",
        "branch":shell["branch"],"worktreePath":shell["worktreePath"],
        "parentThreadId":parent.as_ref().map(|p| &p.0),
        "relationshipToParent":parent.map(|(_,delegated)| if delegated {"subagent"} else {"fork"}),
        "itemCount":shell["itemCount"],"createdAt":shell["createdAt"],"updatedAt":shell["updatedAt"]
    });
    if !shell["group"].is_null() {
        let mut group = shell["group"].take();
        group["name"] = json!(redact(group["name"].as_str()?));
        row["group"] = group;
    }
    if !shared.access.operate || !supervised {
        row["readOnly"] = json!(true);
    }
    Some(row)
}

pub(super) fn configuration(shared: &Shared, space: &Space, id: &str) -> Reply {
    let handle = shared.engine.thread(id).ok_or(MISSING)?;
    let shell = shell(shared, space, &handle).ok_or(MISSING)?;
    let choice = handle
        .read_open(|thread| visible(shared, thread, space).then(|| ids::model(thread.choice())))
        .flatten()
        .ok_or(MISSING)?;
    Ok(json!({"threadId":id,"modelSelection":choice,
        "runtimeMode":shell["runtimeMode"],"interactionMode":shell["interactionMode"]}))
}

fn selectable(shared: &Shared, thread: &Thread, space: &Space, subagents: bool) -> bool {
    visible(shared, thread, space)
        && (subagents
            || thread
                .record()
                .parent()
                .is_none_or(|p| p.delegation.is_none()))
}

// Filter saved outlines before rendering the rows on the requested page.
fn listed(shared: &Shared, space: &Space, args: &Value) -> Vec<(Reverse<u64>, ThreadHandle)> {
    if args["archived"] == true || args["settled"] == true || args["snoozed"] == true {
        return Vec::new();
    }
    let handles = if let Some(key) = args["clientRequestId"].as_str() {
        shared
            .gateway
            .launched(key)
            .and_then(|id| shared.engine.thread(&id))
            .into_iter()
            .collect()
    } else {
        shared.engine.project_threads(space)
    };
    let title = args["titleContains"]
        .as_str()
        .map(|s| s.trim().to_lowercase());
    let query = args["query"].as_str().map(|s| s.trim().to_lowercase());
    let subagents = query.is_none() && args["includeSubagents"] != false;
    let project = query
        .as_ref()
        .is_some_and(|q| space.name.to_lowercase().contains(q));
    let statuses = args["statuses"].as_array().filter(|s| !s.is_empty());
    let mut rows = Vec::new();
    for handle in handles {
        let Some(Some(updated)) = handle.read_open(|thread| {
            if !selectable(shared, thread, space, subagents) {
                return None;
            }
            let record = thread.record();
            let name = match record.title.trim() {
                "" => "Globe thread",
                title => title,
            };
            if let Some(needle) = title.as_ref().or(query.as_ref()) {
                let branch = query.is_some()
                    && thread
                        .branch_name()
                        .is_some_and(|s| s.to_lowercase().contains(needle));
                if !project && !branch && !redact(name).to_lowercase().contains(needle) {
                    return None;
                }
            }
            Some(record.updated_ms)
        }) else {
            continue;
        };
        if let Some(states) = statuses
            && !shell(shared, space, &handle).is_some_and(|row| states.contains(&row["status"]))
        {
            continue;
        }
        rows.push((Reverse(updated), handle));
    }
    rows.sort_unstable_by(|(a, x), (b, y)| a.cmp(b).then_with(|| x.id().cmp(y.id())));
    rows
}

pub(super) fn list(shared: &Shared, space: &Space, args: &Value) -> Reply {
    let all = args["allProjects"] == true;
    if !all && args.get("projectId").is_none() {
        return Err("Pass projectId or set allProjects to true.");
    }
    let threads = listed(shared, space, args);
    let cursor = args["cursor"].as_u64().unwrap_or(0) as usize;
    let limit = args["limit"].as_u64().unwrap_or(10).min(100) as usize;
    let total = threads.len();
    let rows: Vec<_> = threads
        .into_iter()
        .skip(cursor)
        .take(limit)
        .filter_map(|(_, handle)| summary(shared, space, &handle))
        .collect();
    let next = cursor.saturating_add(limit);
    Ok(
        json!({"projectId":(!all).then_some(&shared.project),"currentThreadId":null,
        "threads":rows, "nextCursor":(next < total).then_some(next),"total":total}),
    )
}

pub(super) async fn search(shared: &Shared, space: &Space, args: &Value) -> Reply {
    let query = args["query"].as_str().ok_or(INVALID)?.trim();
    let limit = args["limit"].as_u64().unwrap_or(50) as usize;
    if query.encode_utf16().count() < 2 || limit > 50 {
        return Err(INVALID);
    }
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    for (_, handle) in listed(shared, space, args).into_iter().take(limit) {
        let Some(row) = shell(shared, space, &handle) else {
            continue;
        };
        let title = redact(row["title"].as_str().ok_or(MISSING)?);
        seen.insert(handle.id().to_owned());
        results.push(json!({"threadId":handle.id(),"projectId":shared.project,
            "title":title,"link":link(shared,handle.id(),&title),"source":"title"}));
    }
    if results.len() < limit {
        let response = projection::search::project(
            shared,
            space.clone(),
            json!({"query":query,"limit":limit}),
        )
        .await
        .map_err(error)?;
        for hit in response["matches"].as_array().ok_or(MISSING)? {
            let id = hit["threadId"].as_str().ok_or(MISSING)?;
            if seen.contains(id) {
                continue;
            }
            let Some(handle) = shared.engine.thread(id) else {
                continue;
            };
            if handle.read_open(|thread| selectable(shared, thread, space, false)) != Some(true) {
                continue;
            }
            let Some(row) = projection::shell(&handle, space) else {
                continue;
            };
            let title = redact(row["title"].as_str().ok_or(MISSING)?);
            results.push(json!({"threadId":id,"projectId":shared.project,
                "title":title,"link":link(shared,id,&title),
                "source":hit["source"],"snippet":redact(hit["snippet"].as_str().ok_or(MISSING)?),"messageCreatedAt":hit["messageCreatedAt"]}));
            if results.len() == limit {
                break;
            }
        }
    }
    Ok(json!({"currentThreadId":null,"matches":results}))
}

pub(super) fn accepted_run(handle: &ThreadHandle, space: &Space, message: &str) -> Option<String> {
    handle.read_open(|thread| {
        if !projection::visible(thread, space) {
            return None;
        }
        Some(thread.record().run_id(delivery(thread, message)?.turn?))
    })?
}

pub(super) fn delivery<'a>(
    thread: &'a Thread,
    message: &str,
) -> Option<&'a globe_engine::history::Delivery> {
    thread.record().deliveries.iter().rev().find(|delivery| {
        SupervisedId::from_delivery(&delivery.id)
            .is_some_and(|id| id.message.as_deref() == Some(message))
    })
}
