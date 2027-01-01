//! Wire rows for the active project. Shell reads never open a transcript.
//! Detail keeps cheap, immutable turn references until the lock has been released.
pub(crate) mod queries;
mod queue;
mod request;
pub(crate) mod search;
mod steering;
#[cfg(test)]
mod tests;
mod window;
mod work;

use crate::{Access, Fault, Shared, ids, operations};
use globe_core::{
    git::Target,
    runtime::{InteractionMode, Permissions},
    session::{BlockState, ItemContent, Outcome, Turn, TurnState},
    thread_group::ThreadGroup,
};
use globe_engine::{
    engine::{ImageReceipt, Space, ThreadHandle},
    models::Model,
    thread::{State, Thread},
};
use jiff::Timestamp;
use request::Pending;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use steering::Active;
use window::Window;
use work::Work;

fn time(ms: u64) -> String {
    let stamp = i64::try_from(ms)
        .ok()
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .unwrap_or(Timestamp::UNIX_EPOCH);
    format!("{stamp:.3}")
}

fn nonblank(text: &str, fallback: &'static str) -> String {
    match text.trim() {
        "" => fallback.to_owned(),
        text => text.to_owned(),
    }
}

pub(crate) fn project(space: &Space) -> Value {
    project_row(space, None)
}

fn project_row(space: &Space, shared: Option<&Shared>) -> Value {
    // Globe doesn't record project creation times. Use its stable unknown date.
    let unknown = time(0);
    json!({
        "id":space.id(), "title":nonblank(&space.name, "Globe project"),
        "workspaceRoot":space.root.to_string_lossy(),
        "defaultModelSelection":ids::published(&space.model, shared), "defaultThreadEnvMode":"worktree",
        "scripts":[], "createdAt":unknown, "updatedAt":unknown, "archivedAt":null
    })
}

pub(crate) async fn project_for(space: &Space, shared: &Shared) -> Result<Value, Fault> {
    let mut project = project_row(space, Some(shared));
    if (shared.access.read_files() || shared.access.git_write)
        && let Some(archive) = shared.engine.archive()
    {
        let root = space.root.clone();
        let grants = shared
            .reads
            .perform(move |_| {
                Ok(globe_core::runtime::repositories::SharedRepository::read(
                    archive.root(),
                    &root,
                ))
            })
            .await?;
        if !grants.is_empty() {
            let folders = grants
                .iter()
                .map(|grant| {
                    let path = grant.approval.path();
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .trim();
                    let name = if name.is_empty() || name.encode_utf16().count() > 128 {
                        "Repository"
                    } else {
                        name
                    };
                    json!({"name":name, "path":path, "orbitRepositoryId":grant.id,
                    "orbitGitWrite":grant.write && shared.access.git_write})
                })
                .collect();
            project["trackedFolders"] = Value::Array(folders);
        }
    }
    Ok(project)
}

struct Header {
    active: Option<Active>,
    title: String,
    model: Model,
    permissions: Permissions,
    interaction: InteractionMode,
    branch: Option<String>,
    target: Option<Target>,
    created_ms: u64,
    updated_ms: u64,
    pinned: bool,
    snoozed_until: Option<u64>,
    group: Option<ThreadGroup>,
    unread: bool,
    state: State,
}

pub(crate) fn visible(thread: &Thread, space: &Space) -> bool {
    thread.visible_in(space)
}

fn worktree_path(target: &Target) -> PathBuf {
    target.root.join(&target.tree.subdir)
}

pub(crate) fn checkpoint_repository_path(target: &Target, name: &str) -> PathBuf {
    if target
        .tree
        .companions
        .iter()
        .any(|repo| repo.relative() == Path::new(name))
    {
        worktree_path(target).join(name)
    } else {
        target.project.join(name)
    }
}

impl Header {
    fn read(thread: &Thread, space: &Space, shared: Option<&Shared>) -> Option<Self> {
        let record = thread.record();
        let snoozed_until = shared
            .filter(|s| s.access.operate)
            .and_then(|_| thread.paired_wake_time(space));
        if snoozed_until.is_none()
            && !visible(thread, space)
            && shared
                .and_then(|s| s.outside_draft_owner(thread, space))
                .is_none()
        {
            return None;
        }
        let created = record.sources.get(&0).and_then(|source| source.at_ms);
        Some(Self {
            active: shared.and_then(|shared| Active::read(thread, shared)),
            title: nonblank(&record.title, "Globe thread"),
            model: thread.active_choice().clone(),
            permissions: record.permissions,
            interaction: record.interaction,
            branch: thread
                .branch_name()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
            target: thread.target(),
            created_ms: created.unwrap_or(record.updated_ms),
            updated_ms: record.updated_ms.max(created.unwrap_or(0)),
            pinned: record.pinned,
            snoozed_until,
            group: record.group.clone(),
            unread: thread.summary().unread,
            state: thread.display_state(),
        })
    }

    fn row(&self, handle: &ThreadHandle, space: &Space, shared: Option<&Shared>) -> Value {
        let id = handle.id();
        let group = self
            .group
            .as_ref()
            .filter(|_| handle.engine().thread_groups_enabled());
        let selection = ids::published(&self.model, shared);
        let mode = match self.permissions {
            Permissions::Manual | Permissions::Plan => "approval-required",
            Permissions::Edits => "auto-accept-edits",
            Permissions::Auto => "auto",
            Permissions::Bypass => "full-access",
        };
        let plan =
            self.permissions == Permissions::Plan || self.interaction == InteractionMode::Plan;
        let updated = time(self.updated_ms);
        let worktree = self.target.as_ref().map(worktree_path);
        json!({
            "id":id, "projectId":space.id(), "title":self.title,
            "createdBy":"user", "creationSource":"server",
            "modelSelection":selection, "providerInstanceId":selection["instanceId"],
            "runtimeMode":mode, "interactionMode":if plan { "plan" } else { "default" },
            "branch":self.branch, "worktreePath":worktree.as_ref().map(|p| p.to_string_lossy()),
            "lineage":{"rootThreadId":id, "parentThreadId":null, "relationshipToParent":null},
            "forkedFrom":null, "activeProviderThreadId":self.active.as_ref().map(|active| &active.thread),
            "createdAt":time(self.created_ms), "updatedAt":updated, "archivedAt":null,
            "snoozedUntil":self.snoozed_until.map(time),
            "pinnedAt":self.pinned.then_some(&updated), "group":group, "settledAt":null, "settledOverride":null,
            "lastVisitedAt":(!self.unread).then_some(&updated), "deletedAt":null
        })
    }
}

pub(crate) fn run_status(state: State) -> Option<&'static str> {
    Some(match state {
        State::Preparing(_) => "preparing",
        State::Running | State::Stopping => "running",
        State::Waiting => "waiting",
        State::Error | State::Failed | State::CutOff => "failed",
        State::Stopped => "interrupted",
        State::Background | State::Saving | State::Done => "completed",
        State::Draft | State::New => return None,
    })
}

pub(crate) fn shell(handle: &ThreadHandle, space: &Space) -> Option<Value> {
    shell_for(handle, space, None)
}

pub(crate) fn shell_for(
    handle: &ThreadHandle,
    space: &Space,
    shared: Option<&Shared>,
) -> Option<Value> {
    let (header, count, active, latest_ms, latest) = handle.read_open(|thread| {
        let header = Header::read(thread, space, shared)?;
        let record = thread.record();
        let count = record.turn_count();
        let last = count.checked_sub(1);
        let active = record.opened() && operations::running(thread).is_some();
        let latest_ms = last.and_then(|turn| record.sources.get(&turn)?.at_ms);
        Some((
            header,
            count,
            active,
            latest_ms,
            last.map(|turn| record.run_id(turn)),
        ))
    })??;
    let status = if latest.is_none() {
        "idle"
    } else {
        run_status(header.state)?
    };
    let mut row = header.row(handle, space, shared);
    row["latestRunId"] = json!(latest);
    row["activeRunId"] = json!(latest.filter(|_| active));
    row["latestRunStopRequested"] = json!(header.state == State::Stopping);
    row["status"] = json!(status);
    row["lastError"] = json!((status == "failed").then_some("See Globe for details."));
    row["pendingRuntimeRequest"] = Value::Null;
    row["latestVisibleMessage"] = Value::Null;
    row["latestUserMessageAt"] = json!(latest_ms.map(time));
    row["hasActionableProposedPlan"] = Value::Bool(false);
    // The saved outline counts turns, not blocks. Keep list work independent
    // of transcript size and publish the full item sequence on the detail stream.
    row["itemCount"] = json!(count);
    row["visibleItemCount"] = json!(count);
    Some(row)
}

pub(crate) async fn shell_snapshot(
    shared: &Shared,
    space: &Space,
    mut threads: Vec<Value>,
) -> Result<Value, Fault> {
    let project = project_for(space, shared).await?;
    threads.sort_by(|a, b| {
        b["updatedAt"]
            .as_str()
            .cmp(&a["updatedAt"].as_str())
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    let mut snapshot = json!({
        "schemaVersion":2,"snapshotSequence":shared.next(),"eventLogId":shared.environment,
        "projects":[project],"archivedThreads":[]
    });
    snapshot["threads"] = Value::Array(threads);
    Ok(snapshot)
}

pub(crate) async fn open(shared: &Shared, id: &str) -> Result<(Space, ThreadHandle), Fault> {
    let space = shared.space().ok_or(Fault::Denied)?;
    let handle = shared.engine.thread(id).ok_or(Fault::Missing)?;
    // Check visibility before opening a transcript, including ownership of an idle launch.
    shell_for(&handle, &space, Some(shared)).ok_or(Fault::Missing)?;
    let _ = handle.opened().recv().await;
    Ok((shared.space().ok_or(Fault::Denied)?, handle))
}

struct Exchange {
    turn: Arc<Turn>,
    revision: Option<u64>,
    show_private_files: bool,
    sent: Option<operations::SentMessage>,
    followups: Vec<Option<operations::SentMessage>>,
    model: Model,
    at_ms: u64,
    repositories: Option<Vec<String>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Item(usize),
    Followup(usize),
}

// A steer is anchored between provider items. All three readers need the
// same ordering, including consecutive steers with no reply between them.
fn timeline(turn: &Turn) -> impl DoubleEndedIterator<Item = Part> + '_ {
    turn.entries().flat_map(|(index, followups, item)| {
        followups
            .map(Part::Followup)
            .chain(item.map(|_| Part::Item(index)))
    })
}

impl Exchange {
    fn answers(&self) -> &[globe_core::session::AttachedAnswer] {
        if self.show_private_files {
            &self.turn.question_answers
        } else {
            &[]
        }
    }

    fn attachments(&self, followup: Option<usize>) -> Vec<&ImageReceipt> {
        let (sent, pictures) = match followup {
            Some(index) => (&self.followups[index], &self.turn.followups[index].pictures),
            None => (&self.sent, &self.turn.pictures),
        };
        let Some(sent) = sent else {
            return Vec::new();
        };
        receipts(sent, pictures, self.show_private_files)
    }
}

pub(crate) fn receipts<'a>(
    sent: &'a operations::SentMessage,
    pictures: &[globe_core::session::Picture],
    show_private_files: bool,
) -> Vec<&'a ImageReceipt> {
    // A queue edit can replace uploads. Never publish a local-only file or
    // a receipt for an attachment that didn't reach this turn.
    pictures
        .iter()
        .filter_map(|picture| {
            if let Some(doc) = &picture.document {
                if !show_private_files {
                    return None;
                }
                let id = picture.document_id()?;
                return sent.images.iter().find(|receipt| {
                    receipt.id == id
                        && receipt.kind == "file"
                        && receipt.mime_type == "application/octet-stream"
                        && receipt.name == doc.name
                        && receipt.size_bytes == doc.size_bytes
                });
            }
            let (id, extension) = picture.file.rsplit_once('.')?;
            sent.images.iter().find(|image| {
                image.id == id
                    && image.kind == "image"
                    && matches!(
                        (image.mime_type.as_str(), extension),
                        ("image/png", "png") | ("image/jpeg", "jpg")
                    )
            })
        })
        .collect()
}

pub(crate) async fn load(shared: &Shared, id: &str) -> Result<Value, Fault> {
    let (space, handle) = open(shared, id).await?;
    render(&handle, &space, shared.access, View::Full, Some(shared)).map(|(view, _)| view)
}

#[cfg(test)]
pub(crate) fn detail(handle: &ThreadHandle, space: &Space, access: Access) -> Option<Value> {
    render(handle, space, access, View::Full, None)
        .ok()
        .map(|(view, _)| view)
}

pub(crate) fn snapshot(
    shared: &Shared,
    handle: &ThreadHandle,
    space: &Space,
    bounded: bool,
) -> Result<Value, Fault> {
    let (projection, window) = render(
        handle,
        space,
        shared.access,
        if bounded {
            View::Page(&shared.environment, None)
        } else {
            View::Full
        },
        Some(shared),
    )?;
    let mut snapshot = json!({"snapshotSequence":shared.next()});
    snapshot["projection"] = projection;
    if let Some(window) = window {
        snapshot["hasMoreHistory"] = json!(window.cursor.is_some());
        snapshot["historyCursor"] = json!(window.cursor);
        snapshot["latestLocalTurnOrdinal"] = json!(window.latest);
    }
    Ok(snapshot)
}

pub(crate) fn history(
    shared: &Shared,
    handle: &ThreadHandle,
    space: &Space,
    cursor: &str,
) -> Result<Value, Fault> {
    let (mut projection, window) = render(
        handle,
        space,
        shared.access,
        View::Page(&shared.environment, Some(cursor)),
        Some(shared),
    )?;
    let next = window.ok_or(Fault::Invalid)?.cursor;
    let mut page = json!({"snapshotSequence":shared.next(), "nextCursor":next, "hasMoreHistory":next.is_some()});
    page["items"] = projection["visibleTurnItems"].take();
    page["messages"] = projection["messages"].take();
    Ok(page)
}

pub(crate) fn transcript(
    handle: &ThreadHandle,
    space: &Space,
    access: Access,
    limit: usize,
) -> Result<Value, Fault> {
    let (mut detail, _) = render(handle, space, access, View::Transcript(limit), None)?;
    let mut transcript = json!({
        "threadId":handle.id(), "title":detail["thread"]["title"], "updatedAt":detail["updatedAt"],
    });
    transcript["items"] = detail["visibleTurnItems"].take();
    Ok(transcript)
}

enum View<'a> {
    Full,
    Transcript(usize),
    Page(&'a str, Option<&'a str>),
    Records(Vec<String>),
    Item(&'a str),
}

fn render(
    handle: &ThreadHandle,
    space: &Space,
    access: Access,
    view: View<'_>,
    shared: Option<&Shared>,
) -> Result<(Value, Option<Window>), Fault> {
    let (header, exchanges, pending, live, queued) = handle
        .read_open(|thread| {
            let header = Header::read(thread, space, shared)?;
            let record = thread.record();
            if !record.opened() {
                return None;
            }
            let mut messages = operations::sent_messages(record);
            let exchanges = record
                .session
                .turns()
                .iter()
                .enumerate()
                .map(|(index, turn)| {
                    let source = record.sources.get(&index);
                    Exchange {
                        turn: turn.clone(),
                        revision: record.session.turn_revision(index),
                        show_private_files: access.operate,
                        sent: messages.remove(&(index, None)),
                        followups: (0..turn.followups.len())
                            .map(|part| messages.remove(&(index, Some(part))))
                            .collect(),
                        model: source.map_or(&header.model, |source| &source.model).clone(),
                        at_ms: source
                            .and_then(|source| source.at_ms)
                            .unwrap_or(header.updated_ms),
                        repositories: source
                            .filter(|_| {
                                access.changes && matches!(turn.state, TurnState::Finished(_))
                            })
                            .and_then(|s| s.checkpoints())
                            .map(|(before, _)| before.repositories().map(str::to_owned).collect()),
                    }
                })
                .collect::<Vec<_>>();
            let pending = if access.operate {
                let catalog = shared
                    .filter(|_| {
                        header.state == State::Waiting
                            && header.model.provider == globe_engine::accounts::Provider::Acp
                    })
                    .map(|shared| shared.engine.models());
                operations::direct_request(thread, catalog.as_ref())
                    .map(|request| Pending::read(request, thread.decline_carries_reply()))
            } else {
                None
            };
            let live = access.changes.then(|| work::live_calls(&record.session));
            let queued = match &view {
                View::Full | View::Page(_, None) | View::Records(_) => queue::read(thread, shared),
                _ => Vec::new(),
            };
            Some((header, exchanges, pending, live, queued))
        })
        .flatten()
        .ok_or(Fault::Missing)?;

    let id = handle.id();
    let work = live.map(|calls| Work::new(id, &exchanges, header.target.as_ref(), calls));
    let mut rows = Rows::default();
    match view {
        View::Full => {}
        View::Transcript(limit) => {
            Window::check_export(&exchanges, work.as_ref(), pending.is_some(), limit)?;
            rows.fields = Some(vec!["visibleTurnItems".into()]);
        }
        View::Records(fields) => rows.fields = Some(fields),
        View::Item(item) => {
            rows.fields = Some(vec!["turnItems".into()]);
            rows.window = Some(Window::one(
                id,
                &exchanges,
                work.as_ref(),
                pending.is_some(),
                item,
            ));
        }
        View::Page(environment, cursor) => {
            if cursor.is_some() {
                rows.fields = Some(vec!["messages".into(), "visibleTurnItems".into()]);
            }
            rows.window = Some(Window::select(
                environment,
                id,
                &exchanges,
                work.as_ref(),
                pending.is_some(),
                cursor,
            )?);
        }
    }
    let controls = ["runs", "nodes", "checkpointScopes", "checkpoints"]
        .iter()
        .any(|field| rows.wants(field));
    for (index, exchange) in exchanges.iter().enumerate() {
        if !controls
            && rows
                .window
                .as_ref()
                .is_some_and(|window| !window.contains_turn(index))
        {
            continue;
        }
        let last = index + 1 == exchanges.len();
        let run = Run {
            thread: id,
            index,
            id: ids::run_at(id, index, exchange.revision),
            revision: exchange.revision,
            started: time(exchange.at_ms),
            updated: time(if last {
                header.updated_ms.max(exchange.at_ms)
            } else {
                exchange.at_ms
            }),
            prompted: exchange.turn.prompt.is_some(),
        };
        rows.exchange(
            &run,
            exchange,
            last && header.state == State::Waiting,
            work.as_ref(),
            controls,
            shared,
        );
        if last
            && rows.includes(index, window::REQUEST)
            && let Some(pending) = &pending
        {
            pending.project(&run, &mut rows);
        }
    }
    let window = rows.window.take();
    let app = header.row(handle, space, shared);
    queue::project(&mut rows, &app, exchanges.len(), queued);
    let sessions = rows.wants("providerSessions");
    let threads = rows.wants("providerThreads");
    let mut projection = rows.projection(app);
    if let Some(active) = header.active {
        active.project(&mut projection, sessions, threads, space);
    }
    Ok((projection, window))
}

struct Run<'a> {
    thread: &'a str,
    index: usize,
    revision: Option<u64>,
    id: String,
    started: String,
    updated: String,
    prompted: bool,
}

impl Run<'_> {
    fn item(&self, id: &str, status: &str) -> Value {
        json!({
            "id":id, "threadId":self.thread, "runId":self.prompted.then_some(&self.id),
            "nodeId":null, "providerThreadId":null, "providerTurnId":null,
            "nativeItemRef":null, "parentItemId":null, "title":null,
            "status":status, "startedAt":self.started, "updatedAt":self.updated,
            "completedAt":(!matches!(status, "running" | "waiting")).then_some(&self.updated)
        })
    }
}

#[derive(Default)]
struct Rows {
    window: Option<Window>,
    fields: Option<Vec<String>>,
    runs: Vec<Value>,
    messages: Vec<Value>,
    items: Vec<Value>,
    requests: Vec<Value>,
    nodes: Vec<Value>,
    scopes: Vec<Value>,
    checkpoints: Vec<Value>,
    last_checkpoint: HashMap<String, (usize, String)>,
}

impl Rows {
    fn wants(&self, field: &str) -> bool {
        self.fields
            .as_ref()
            .is_none_or(|fields| fields.iter().any(|name| name == field))
    }

    fn includes(&self, turn: usize, slot: usize) -> bool {
        self.window
            .as_ref()
            .is_none_or(|window| window.includes(turn, slot))
    }

    fn exchange(
        &mut self,
        run: &Run,
        exchange: &Exchange,
        waiting: bool,
        work: Option<&Work>,
        controls: bool,
        shared: Option<&Shared>,
    ) {
        let turn = &exchange.turn;
        if let Some(prompt) = &turn.prompt {
            let user = exchange
                .sent
                .as_ref()
                .map(|sent| sent.id.clone())
                .unwrap_or_else(|| ids::message(run.thread, run.index, "user", 0));
            if controls {
                let status = match turn.state {
                    TurnState::Queued => "queued",
                    TurnState::Running { .. } if waiting => "waiting",
                    TurnState::Running { .. } => "running",
                    TurnState::Finished(Outcome::Completed) => "completed",
                    TurnState::Finished(Outcome::Interrupted) => "interrupted",
                    TurnState::Finished(Outcome::Abandoned | Outcome::Failed { .. }) => "failed",
                };
                let selection = ids::published(&exchange.model, shared);
                let mut row = json!({
                    "id":run.id, "threadId":run.thread, "ordinal":run.index+1,
                    "modelSelection":selection, "providerInstanceId":selection["instanceId"],
                    "providerThreadId":null, "userMessageId":user, "rootNodeId":null,
                    "activeAttemptId":null, "status":status, "requestedAt":run.started,
                    "startedAt":(!matches!(turn.state, TurnState::Queued)).then_some(&run.started),
                    "completedAt":matches!(turn.state, TurnState::Finished(_)).then_some(&run.updated),
                    "checkpointId":null, "contextHandoffId":null
                });
                if let Some(repositories) = &exchange.repositories
                    && let Some(work) = work
                {
                    work.checkpoint(self, run, status, &mut row, repositories);
                }
                if self.wants("runs") {
                    self.runs.push(row);
                }
            }
            if self.includes(run.index, 0) {
                self.message(run, &user, prompt, 0, None, &exchange.attachments(None));
            }
        }
        for (slot, entry) in timeline(turn).enumerate() {
            if !self.includes(run.index, slot + 1) {
                continue;
            }
            let part = match entry {
                Part::Item(part) => part,
                Part::Followup(index) => {
                    let id = exchange.followups[index]
                        .as_ref()
                        .map(|sent| sent.id.clone())
                        .unwrap_or_else(|| ids::message(run.thread, run.index, "user", index + 1));
                    self.message(
                        run,
                        &id,
                        &turn.followups[index].text,
                        index + 1,
                        None,
                        &exchange.attachments(Some(index)),
                    );
                    continue;
                }
            };
            let item = &turn.items[part];
            match &item.content {
                ItemContent::Text(text) => {
                    let id = ids::message(run.thread, run.index, "assistant", part);
                    self.message(run, &id, text, part, Some(item.state), &[]);
                }
                ItemContent::ToolCall(tool) => {
                    if let Some(work) = work {
                        let stopped = item.state == BlockState::Aborted
                            || matches!(turn.state, TurnState::Finished(_));
                        work.tool(self, run, part, tool, stopped);
                    }
                }
                ItemContent::Thinking(_) => {}
            }
        }
        for (index, answer) in exchange.answers().iter().enumerate() {
            if self.includes(run.index, window::ANSWER + index) {
                self.answer(run, index, answer);
            }
        }
    }

    fn message(
        &mut self,
        run: &Run,
        id: &str,
        text: &str,
        part: usize,
        reply: Option<BlockState>,
        attachments: &[&ImageReceipt],
    ) {
        let streaming = reply == Some(BlockState::Streaming);
        let (role, author, source) = if reply.is_some() {
            ("assistant", "agent", "provider")
        } else {
            ("user", "user", "server")
        };
        if self.wants("messages") {
            self.messages.push(json!({
            "id":id, "threadId":run.thread, "runId":run.prompted.then_some(&run.id),
            "nodeId":null, "role":role, "text":text, "attachments":attachments, "streaming":streaming,
            "createdBy":author, "creationSource":source, "createdAt":run.started,
            "updatedAt":if reply.is_some() { &run.updated } else { &run.started }
            }));
        }
        if !self.wants("turnItems") && !self.wants("visibleTurnItems") {
            return;
        }
        let status = match reply {
            Some(BlockState::Streaming) => "running",
            Some(BlockState::Aborted) => "interrupted",
            Some(BlockState::Completed) | None => "completed",
        };
        let item_id = ids::message(run.thread, run.index, role, part);
        let mut item = run.item(&format!("{item_id}:item"), status);
        item["messageId"] = json!(id);
        item["text"] = json!(text);
        if reply.is_some() {
            item["type"] = json!("assistant_message");
            item["streaming"] = json!(streaming);
        } else {
            item["type"] = json!("user_message");
            item["createdBy"] = json!(author);
            item["creationSource"] = json!(source);
            item["inputIntent"] = json!(if part == 0 { "turn_start" } else { "steer" });
            item["attachments"] = json!(attachments);
            item["completedAt"] = json!(run.started);
            item["updatedAt"] = json!(run.started);
        }
        self.item(item);
    }

    fn item(&mut self, mut item: Value) {
        if !self.wants("turnItems") && !self.wants("visibleTurnItems") {
            return;
        }
        item["ordinal"] = json!(self.window.as_ref().map_or(0, |w| w.ordinal) + self.items.len());
        self.items.push(item);
    }

    fn projection(mut self, thread: Value) -> Value {
        let visible = if !self.wants("visibleTurnItems") {
            Vec::new()
        } else if self.wants("turnItems") {
            self.items.clone()
        } else {
            std::mem::take(&mut self.items)
        };
        let visible = visible
            .into_iter()
            .enumerate()
            .map(|(position, item)| {
                let mut row = json!({
                    "position":position, "visibility":"local",
                    "sourceThreadId":item["threadId"], "sourceItemId":item["id"]
                });
                row["item"] = item;
                row
            })
            .collect();
        let mut projection = json!({
            "attempts":[], "subagents":[], "providerSessions":[], "providerThreads":[],
            "providerTurns":[], "plans":[],
            "contextHandoffs":[], "contextTransfers":[], "updatedAt":thread["updatedAt"]
        });
        projection["thread"] = thread;
        projection["runs"] = Value::Array(self.runs);
        projection["messages"] = Value::Array(self.messages);
        projection["turnItems"] = Value::Array(self.items);
        projection["visibleTurnItems"] = Value::Array(visible);
        projection["runtimeRequests"] = Value::Array(self.requests);
        projection["nodes"] = Value::Array(self.nodes);
        projection["checkpointScopes"] = Value::Array(self.scopes);
        projection["checkpoints"] = Value::Array(self.checkpoints);
        if let Some(fields) = self.fields {
            for field in [
                "runtimeRequests",
                "nodes",
                "checkpointScopes",
                "checkpoints",
            ] {
                if !fields.iter().any(|name| name == field) {
                    projection[field] = json!([]);
                }
            }
        }
        projection
    }
}
