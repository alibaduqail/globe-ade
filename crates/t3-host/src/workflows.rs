//! Project-only workflow operations shared by the authenticated socket and MCP.
//! Each transport decides who can control runs and supplies its own private drafts.
use crate::{Fault, Shared, Space};
use globe_engine::engine::cli::workflows::{
    ProjectAuthor, ProjectControl, ProjectDrafts, ProjectQuery,
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Author {
    pub(crate) id: Uuid,
    pub(crate) drafts: Arc<ProjectDrafts>,
}

pub(crate) async fn direct(
    shared: &Shared,
    space: &Space,
    mut payload: Value,
    probe: bool,
) -> Result<Value, Fault> {
    if payload["projectId"] != space.id() || shared.project != space.id() {
        return Err(Fault::Denied);
    }
    if payload
        .as_object()
        .is_none_or(|map| map.len() != if probe { 1 } else { 2 })
    {
        return Err(Fault::Invalid);
    }
    let read = shared.access.workflows && !shared.guest;
    let control = read
        && shared.access.operate
        && shared.engine.can_control_project_workflows(&shared.project);
    let start = control && shared.managed;
    let author = shared.draft_author.clone().filter(|_| start);
    if probe {
        return Ok(
            json!({"read":read, "control":control, "start":start, "drafts":author.is_some()}),
        );
    }
    if !read {
        return Err(Fault::Denied);
    }
    let request = payload.get_mut("request").ok_or(Fault::Invalid)?.take();
    run(shared, space, request, control, author).await
}

fn draft_action(args: &Value) -> bool {
    matches!(
        args["action"].as_str(),
        Some("define" | "get" | "delete" | "startDraft")
    )
}

pub(crate) fn workflow_control(args: &Value) -> bool {
    draft_action(args) || matches!(args["action"].as_str(), Some("cancel" | "signal" | "start"))
}

pub(crate) async fn run(
    shared: &Shared,
    space: &Space,
    args: Value,
    control: bool,
    author: Option<Author>,
) -> Result<Value, Fault> {
    if args["limit"].as_u64().is_some_and(|limit| limit > 500) {
        return Err(Fault::Invalid);
    }
    let engine = shared.engine.clone();
    let value = if draft_action(&args) {
        let author = author.ok_or(Fault::Denied)?;
        let command: ProjectAuthor = serde_json::from_value(args).map_err(|_| Fault::Invalid)?;
        let target = space.clone();
        shared
            .reads
            .perform(move |stop| {
                engine
                    .author_project_workflow(&target, author.id, &author.drafts, command, stop)
                    .map_err(crate::operations::rejection)
            })
            .await
    } else if workflow_control(&args) {
        if !control || (args["action"] == "start" && !shared.managed) {
            return Err(Fault::Denied);
        }
        let command: ProjectControl = serde_json::from_value(args).map_err(|_| Fault::Invalid)?;
        let target = space.clone();
        shared
            .reads
            .perform(move |stop| {
                engine
                    .control_project_workflow(&target, command, stop)
                    .map_err(crate::operations::rejection)
            })
            .await
    } else {
        let query: ProjectQuery = serde_json::from_value(args).map_err(|_| Fault::Invalid)?;
        let project = shared.project.clone();
        shared
            .reads
            .perform(move |_| {
                engine
                    .project_workflows(&project, query)
                    .map_err(|_| Fault::Unavailable)?
                    .ok_or(Fault::Missing)
            })
            .await
    }?;
    if shared.space().as_ref() != Some(space) {
        return Err(Fault::Missing);
    }
    Ok(value)
}
