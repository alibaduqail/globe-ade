use super::{
    Fault, Header, Rows, Shared, Space, Value, View, json, nonblank, open, render, shell_for,
    visible,
};

pub(crate) async fn projection(shared: &Shared, id: &str, payload: &Value) -> Result<Value, Fault> {
    let view = if let Some(fields) = payload.get("fields") {
        let fields = fields
            .as_array()
            .filter(|fields| fields.len() <= 32)
            .ok_or(Fault::Invalid)?;
        let mut selected = Vec::new();
        for field in fields {
            match field.as_str() {
                Some(
                    name @ ("runs" | "nodes" | "runtimeRequests" | "messages" | "turnItems"
                    | "checkpointScopes" | "checkpoints" | "providerSessions"
                    | "providerThreads"),
                ) => selected.push(name.to_owned()),
                Some(
                    "attempts" | "subagents" | "providerTurns" | "plans" | "contextHandoffs"
                    | "contextTransfers",
                ) => {}
                _ => return Err(Fault::Invalid),
            }
        }
        if selected.is_empty() {
            let space = shared.space().ok_or(Fault::Missing)?;
            let handle = shared.engine.thread(id).ok_or(Fault::Missing)?;
            let header = handle
                .read_open(|thread| Header::read(thread, &space, Some(shared)))
                .flatten()
                .ok_or(Fault::Missing)?;
            return Ok(Rows::default().projection(header.row(&handle, &space, Some(shared))));
        }
        View::Records(selected)
    } else {
        View::Page(&shared.environment, None)
    };
    let (space, handle) = open(shared, id).await?;
    render(&handle, &space, shared.access, view, Some(shared)).map(|(projection, _)| projection)
}

pub(crate) fn links(
    shared: &Shared,
    space: &Space,
    payload: &Value,
    metadata: bool,
) -> Result<Value, Fault> {
    let ids = payload["threadIds"]
        .as_array()
        .filter(|ids| ids.len() <= 4096)
        .ok_or(Fault::Invalid)?;
    let mut result = serde_json::Map::new();
    for id in ids {
        let id = id
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 1024)
            .ok_or(Fault::Invalid)?;
        if result.contains_key(id) || matches!(id, "__proto__" | "constructor" | "prototype") {
            continue;
        }
        let Some(handle) = shared.engine.thread(id) else {
            continue;
        };
        let Some(Some(title)) = handle.read_open(|thread| {
            visible(thread, space).then(|| nonblank(&thread.record().title, "Globe thread"))
        }) else {
            continue;
        };
        let value = if metadata {
            json!({"title":title, "projectId":shared.project})
        } else {
            Value::String(title)
        };
        result.insert(id.to_owned(), value);
    }
    Ok(Value::Object(result))
}

pub(crate) async fn item(shared: &Shared, id: &str, payload: &Value) -> Result<Value, Fault> {
    let item = payload["itemId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 1024)
        .ok_or(Fault::Invalid)?;
    let (space, handle) = open(shared, id).await?;
    let (mut projection, _) = render(
        &handle,
        &space,
        shared.access,
        View::Item(item),
        Some(shared),
    )?;
    let mut result = json!({"item":null});
    if projection["turnItems"][0]["id"] == item {
        result["item"] = projection["turnItems"][0].take();
    }
    Ok(result)
}

pub(crate) fn family(shared: &Shared, space: &Space, id: &str) -> Value {
    // Every native thread currently names itself as its lineage root.
    let row = shared
        .engine
        .thread(id)
        .and_then(|handle| shell_for(&handle, space, Some(shared)));
    json!({"snapshotSequence":shared.next(), "threads":row.into_iter().collect::<Vec<_>>()})
}
