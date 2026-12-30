//! The non-compact shell and thread streams from contracts/src/orchestrationV2.ts.
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use globe_core::thread_group::ThreadGroup;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    Activity, Approval, ApprovalOption, Checkpoint, Decision, Error, Message, MessageItem, Project,
    Questions, Shell, Thread, ThreadSummary,
};

pub(super) fn decode<T: DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|_| Error::Protocol)
}

#[derive(Default)]
pub(super) struct ShellState {
    pub view: Shell,
    pub sequence: Option<u64>,
    groups_enabled: bool,
    hidden_groups: HashMap<String, ThreadGroup>,
    archive: HashMap<String, Weak<ThreadSummary>>,
    last_removal: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    snapshot_sequence: u64,
    projects: Vec<Project>,
    threads: Vec<ThreadSummary>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all_fields = "camelCase")]
enum ShellItem {
    #[serde(rename = "snapshot")]
    Snapshot {
        snapshot: Snapshot,
        resolved_repository_identity_roots: Option<Vec<String>>,
    },
    #[serde(rename = "project.updated")]
    ProjectUpdated { sequence: u64, project: Project },
    #[serde(rename = "project.removed")]
    ProjectRemoved { sequence: u64, project_id: String },
    #[serde(rename = "thread.updated")]
    ThreadUpdated {
        sequence: u64,
        location: Location,
        thread: Box<ThreadSummary>,
    },
    #[serde(rename = "thread.removed")]
    ThreadRemoved { sequence: u64, thread_id: String },
    #[serde(rename = "synchronized")]
    Synchronized,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Location {
    Active,
    Archive,
}

impl ShellState {
    // Upstream keeps membership in the shell while groups are off. A settings
    // update can be the only event when they become visible again.
    pub fn set_groups_enabled(&mut self, enabled: bool) -> bool {
        if self.groups_enabled == enabled {
            return false;
        }
        self.groups_enabled = enabled;
        for row in &mut self.view.threads {
            if enabled {
                if let Some(group) = self.hidden_groups.remove(&row.id) {
                    Arc::make_mut(row).placement.group = Some(group);
                }
            } else if row.placement.group.is_some() {
                let row = Arc::make_mut(row);
                if let Some(group) = row.placement.group.take() {
                    self.hidden_groups.insert(row.id.clone(), group);
                }
            }
        }
        true
    }

    fn active(&mut self, mut row: ThreadSummary) -> ThreadSummary {
        if !self.groups_enabled
            && let Some(group) = row.placement.group.take()
        {
            self.hidden_groups.insert(row.id.clone(), group);
        }
        row
    }

    pub fn archive_open(&self) -> bool {
        self.archive.values().any(|row| row.strong_count() > 0)
    }

    pub fn archive(&mut self, value: Value) -> Result<Shell, Error> {
        let snapshot: Snapshot = decode(value)?;
        if snapshot.snapshot_sequence < self.last_removal {
            return Err(Error::StaleSelection);
        }
        let active: std::collections::HashSet<_> =
            self.view.threads.iter().map(|t| &t.id).collect();
        let threads: Vec<_> = snapshot
            .threads
            .into_iter()
            .filter(|row| row.placement.archived_at.is_some() && !active.contains(&row.id))
            .map(|mut row| {
                if !self.groups_enabled {
                    row.placement.group = None;
                }
                Arc::new(row)
            })
            .collect();
        self.archive = threads
            .iter()
            .map(|row| (row.id.clone(), Arc::downgrade(row)))
            .collect();
        Ok(Shell {
            threads,
            projects: snapshot.projects.into_iter().map(Arc::new).collect(),
        })
    }

    pub fn archived(&self, thread: &Arc<ThreadSummary>) -> bool {
        self.archive
            .get(&thread.id)
            .is_some_and(|row| std::ptr::eq(row.as_ptr(), Arc::as_ptr(thread)))
    }

    pub fn apply(&mut self, value: Value) -> Result<bool, Error> {
        let item = decode(value)?;
        let next = match &item {
            ShellItem::Synchronized => return Ok(false),
            ShellItem::Snapshot {
                snapshot,
                resolved_repository_identity_roots,
            } => {
                // The server also sends identity-only refreshes as "snapshots"
                // with no threads. They must never replace the active shell.
                if resolved_repository_identity_roots.is_some() {
                    return Ok(false);
                }
                snapshot.snapshot_sequence
            }
            ShellItem::ProjectUpdated { sequence, .. }
            | ShellItem::ProjectRemoved { sequence, .. }
            | ShellItem::ThreadUpdated { sequence, .. }
            | ShellItem::ThreadRemoved { sequence, .. } => *sequence,
        };
        if self.sequence.is_some_and(|previous| next <= previous) {
            return Ok(false);
        }
        if self.sequence.is_none() && !matches!(item, ShellItem::Snapshot { .. }) {
            return Err(Error::Protocol);
        }
        match item {
            ShellItem::Snapshot { snapshot, .. } => {
                self.archive.clear();
                self.hidden_groups.clear();
                self.view = Shell {
                    projects: snapshot.projects.into_iter().map(Arc::new).collect(),
                    threads: snapshot
                        .threads
                        .into_iter()
                        .map(|row| Arc::new(self.active(row)))
                        .collect(),
                };
            }
            ShellItem::ProjectUpdated { project, .. } => {
                upsert(&mut self.view.projects, project, |a, b| a.id == b.id);
            }
            ShellItem::ProjectRemoved { project_id, .. } => {
                self.view.projects.retain(|row| row.id != project_id);
            }
            ShellItem::ThreadUpdated {
                thread, location, ..
            } => {
                self.archive.remove(&thread.id);
                self.hidden_groups.remove(&thread.id);
                match location {
                    Location::Active => {
                        let row = self.active(*thread);
                        upsert(&mut self.view.threads, row, |a, b| a.id == b.id);
                    }
                    Location::Archive => self.view.threads.retain(|row| row.id != thread.id),
                }
            }
            ShellItem::ThreadRemoved { thread_id, .. } => {
                self.last_removal = next;
                self.archive.remove(&thread_id);
                self.hidden_groups.remove(&thread_id);
                self.view.threads.retain(|row| row.id != thread_id);
            }
            ShellItem::Synchronized => return Ok(false),
        }
        self.sequence = Some(next);
        Ok(true)
    }
}

fn upsert<T>(items: &mut Vec<Arc<T>>, item: T, same: fn(&T, &T) -> bool) {
    if let Some(slot) = items.iter_mut().rev().find(|old| same(old, &item)) {
        *slot = Arc::new(item);
    } else {
        items.push(Arc::new(item));
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all_fields = "camelCase")]
enum ThreadItem {
    #[serde(rename = "snapshot")]
    Snapshot {
        snapshot_sequence: u64,
        projection: Box<Projection>,
        #[serde(flatten)]
        history: crate::history::Metadata,
    },
    #[serde(rename = "event")]
    Event { sequence: u64, event: DomainEvent },
    #[serde(rename = "synchronized")]
    Synchronized,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Projection {
    thread: crate::history::Identity,
    #[serde(default)]
    runs: Vec<crate::queue::Run>,
    messages: Vec<Message>,
    runtime_requests: Vec<RuntimeRequest>,
    turn_items: Vec<Value>,
    #[serde(default)]
    visible_turn_items: Vec<crate::history::Row>,
    #[serde(default)]
    checkpoints: Vec<Checkpoint>,
    #[serde(default)]
    provider_sessions: Vec<crate::steering::Session>,
    #[serde(default)]
    provider_threads: Vec<crate::steering::ProviderThread>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomainEvent {
    thread_id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    payload: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeRequest {
    id: String,
    kind: String,
    status: String,
    response_capability: Capability,
}

#[derive(Deserialize)]
struct Capability {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prompt {
    request_id: String,
    request_kind: String,
    prompt: Option<String>,
    reason: Option<String>,
    app_name: Option<String>,
    push_hooks: Option<PushHooks>,
    options: Option<Vec<ApprovalOption>>,
}

#[derive(Deserialize)]
struct PushHooks {
    branch: String,
    files: Vec<String>,
    commands: Vec<Hook>,
}

#[derive(Deserialize)]
struct Hook {
    name: String,
    command: String,
}

impl Prompt {
    fn approval(self, can_remember: bool) -> Approval {
        let mut lines = self
            .app_name
            .into_iter()
            .chain(self.prompt)
            .chain(self.reason)
            .collect::<Vec<_>>();
        if let Some(hooks) = self.push_hooks {
            lines.push(format!(
                "Run the repository's push hooks on {}?",
                hooks.branch
            ));
            lines.extend(hooks.files);
            lines.extend(
                hooks
                    .commands
                    .into_iter()
                    .map(|hook| format!("{}: {}", hook.name, hook.command)),
            );
        }
        let mut options = self.options.unwrap_or_else(|| {
            [
                (Decision::Accept, "Allow once"),
                (Decision::AcceptForSession, "Allow for this session"),
                (Decision::Decline, "Decline"),
                (Decision::Cancel, "Cancel"),
            ]
            .into_iter()
            .map(|(decision, label)| ApprovalOption {
                label: label.to_owned(),
                decision,
                warning: None,
                scope: None,
            })
            .collect()
        });
        if !can_remember {
            options.retain(|option| option.scope.as_deref() != Some("project"));
        }
        Approval {
            id: self.request_id,
            prompt: lines.join("\n"),
            kind: self.request_kind,
            options,
        }
    }
}

pub(super) struct Detail {
    pub view: Thread,
    queue: crate::queue::Pending,
    pub history: crate::history::Window,
    pub sequence: Option<u64>,
    pub needs_snapshot: bool,
    can_remember: bool,
    pending: HashMap<String, String>,
    message_items: HashMap<String, MessageItem>,
    prompts: HashMap<String, Approval>,
    questions: HashMap<String, Arc<Questions>>,
}

impl Detail {
    pub fn new(id: String, can_remember: bool) -> Self {
        Self {
            queue: Default::default(),
            history: Default::default(),
            view: Thread {
                id,
                history: Default::default(),
                sessions: Default::default(),
                queue: vec![],
                messages: vec![],
                activity: vec![],
                checkpoints: vec![],
                approvals: vec![],
                questions: vec![],
            },
            sequence: None,
            needs_snapshot: false,
            can_remember,
            pending: HashMap::new(),
            message_items: HashMap::new(),
            prompts: HashMap::new(),
            questions: HashMap::new(),
        }
    }

    pub fn apply(&mut self, value: Value) -> Result<bool, Error> {
        match decode(value)? {
            ThreadItem::Synchronized => Ok(false),
            ThreadItem::Snapshot {
                snapshot_sequence,
                projection,
                history,
            } => {
                if projection.thread.id != self.view.id
                    || projection
                        .checkpoints
                        .iter()
                        .any(|cp| cp.thread_id != self.view.id)
                    || projection
                        .messages
                        .iter()
                        .any(|msg| msg.thread_id != self.view.id)
                {
                    return Err(Error::Protocol);
                }
                self.sequence = Some(snapshot_sequence);
                self.needs_snapshot = false;
                let previous = std::mem::take(&mut self.view.messages);
                let activity = std::mem::take(&mut self.view.activity);
                self.message_items.clear();
                self.view.sessions = Default::default();
                self.view.sessions.sessions = projection.provider_sessions;
                for thread in projection.provider_threads {
                    self.view.sessions.associate(thread);
                }
                self.view.checkpoints = projection.checkpoints.into_iter().map(Arc::new).collect();
                self.view.approvals.clear();
                self.view.questions.clear();
                self.questions.clear();
                self.pending.clear();
                self.prompts.clear();
                for request in projection.runtime_requests {
                    if is_live(&request) {
                        self.pending.insert(request.id, request.kind);
                    }
                }
                for item in projection.turn_items {
                    self.turn_item(item, true)?;
                }
                self.view.messages = projection
                    .messages
                    .into_iter()
                    .map(|mut message| {
                        message.item = self.message_items.remove(&message.id).unwrap_or_default();
                        Arc::new(message)
                    })
                    .collect();
                self.history.snapshot(
                    &mut self.view,
                    (previous, activity),
                    history,
                    projection.thread,
                    projection.visible_turn_items,
                    &projection.runs,
                )?;
                self.queue.snapshot(&mut self.view, projection.runs)?;
                Ok(true)
            }
            ThreadItem::Event { sequence, event } => {
                if event.thread_id != self.view.id {
                    return Err(Error::Protocol);
                }
                if sequence <= self.sequence.ok_or(Error::Protocol)? {
                    return Ok(false);
                }
                self.sequence = Some(sequence);
                match event.kind.as_str() {
                    "run.created" | "run.updated" => {
                        let run: crate::queue::Run = decode(event.payload)?;
                        let rollback = run.rollback();
                        if let Some((id, prompt)) = rollback {
                            self.history.rollback(&mut self.view, id, prompt);
                            // A cursor may now point inside a discarded run. Rows
                            // without a run ID also need an authoritative window.
                            self.needs_snapshot |= self.view.history != crate::History::Complete
                                || self.view.messages.iter().any(|m| m.run_id.is_none())
                                || self.view.activity.iter().any(|a| a.run_id.is_none());
                        }
                        let rewound = rollback.is_some();
                        return Ok(self.queue.run(&mut self.view, run)? || rewound);
                    }
                    "provider-session.updated" | "provider-session.attached" => {
                        self.view.sessions.update(decode(event.payload)?);
                    }
                    "provider-session.detached" => {
                        if let Some(id) = event.payload["providerSessionId"].as_str() {
                            self.view.sessions.remove(id);
                        }
                    }
                    "provider-thread.updated" => {
                        self.view.sessions.associate(decode(event.payload)?);
                    }
                    "message.updated" => {
                        let mut message: Message = decode(event.payload)?;
                        if message.thread_id != self.view.id {
                            return Err(Error::Protocol);
                        }
                        if self.history.discarded_message(&message) {
                            return Ok(false);
                        }
                        if self.queue.message(&mut self.view, &message)? {
                            return Ok(true);
                        }
                        if let Some(slot) = self
                            .view
                            .messages
                            .iter_mut()
                            .rev()
                            .find(|m| m.id == message.id && m.thread_id == message.thread_id)
                        {
                            message.item = slot.item;
                            *slot = Arc::new(message);
                        } else {
                            message.item =
                                self.message_items.remove(&message.id).unwrap_or_default();
                            self.view.messages.push(Arc::new(message));
                        }
                    }
                    "runtime-request.updated" => {
                        let request: RuntimeRequest = decode(event.payload)?;
                        if is_live(&request) {
                            self.pending.insert(request.id.clone(), request.kind);
                        } else {
                            self.pending.remove(&request.id);
                            self.prompts.remove(&request.id);
                            self.questions.remove(&request.id);
                        }
                        self.refresh(&request.id);
                    }
                    "turn-item.updated" => return self.turn_item(event.payload, false),
                    "checkpoint.captured" => {
                        let cp: Checkpoint = decode(event.payload)?;
                        if cp.thread_id != self.view.id {
                            return Err(Error::Protocol);
                        }
                        upsert(&mut self.view.checkpoints, cp, |a, b| a.id == b.id);
                    }
                    _ => return Ok(false),
                }
                Ok(true)
            }
        }
    }

    fn turn_item(&mut self, value: Value, snapshot: bool) -> Result<bool, Error> {
        if !snapshot && self.history.discarded(value["runId"].as_str()) {
            return Ok(false);
        }
        match value["type"].as_str() {
            Some("user_message" | "assistant_message") => {
                if value["threadId"]
                    .as_str()
                    .is_some_and(|id| id != self.view.id)
                {
                    return Err(Error::Protocol);
                }
                let Some((id, item)) = MessageItem::read(&value) else {
                    return Ok(false);
                };
                if !snapshot
                    && let Some(message) = self
                        .view
                        .messages
                        .iter_mut()
                        .rev()
                        .find(|m| m.id == id && m.thread_id == self.view.id)
                {
                    if message.item == item {
                        return Ok(false);
                    }
                    Arc::make_mut(message).item = item;
                } else {
                    // Either stream may deliver its half of a new message first.
                    self.message_items.insert(id.to_owned(), item);
                    return Ok(false);
                }
            }
            Some("approval_request" | "user_input_request") => {
                if value["threadId"]
                    .as_str()
                    .is_some_and(|id| id != self.view.id)
                {
                    return Err(Error::Protocol);
                }
                if snapshot
                    && !value["requestId"]
                        .as_str()
                        .is_some_and(|id| self.pending.contains_key(id))
                {
                    return Ok(false);
                }
                if value["type"] == "approval_request" {
                    self.prompt(decode(value)?);
                } else {
                    self.question(decode(value)?);
                }
            }
            _ => {
                let Some(item) = Activity::from_item(value, &self.view.id)? else {
                    return Ok(false);
                };
                if snapshot {
                    self.view.activity.push(Arc::new(item));
                } else {
                    upsert(&mut self.view.activity, item, |a, b| {
                        a.id == b.id && a.thread_id == b.thread_id
                    });
                }
            }
        }
        Ok(true)
    }

    fn question(&mut self, questions: Questions) {
        let id = questions.request_id.clone();
        self.questions.insert(id.clone(), Arc::new(questions));
        self.refresh(&id);
    }

    fn prompt(&mut self, prompt: Prompt) {
        let id = prompt.request_id.clone();
        self.prompts
            .insert(id.clone(), prompt.approval(self.can_remember));
        self.refresh(&id);
    }

    pub fn answered(&mut self, id: &str) -> bool {
        self.pending.remove(id);
        self.prompts.remove(id);
        self.questions.remove(id);
        let before = self.view.approvals.len() + self.view.questions.len();
        self.refresh(id);
        self.view.approvals.len() + self.view.questions.len() != before
    }

    // A turn item describes the choice. Only its live runtime request authorizes a reply.
    fn refresh(&mut self, id: &str) {
        self.view
            .questions
            .retain(|request| request.request_id != id);
        if let Some(questions) = self.questions.get(id)
            && self.pending.get(id).is_some_and(|k| k == "user_input")
        {
            self.view.questions.push(questions.clone());
        }
        self.view.approvals.retain(|item| item.id != id);
        if let Some(prompt) = self.prompts.get(id)
            && self.pending.get(id) == Some(&prompt.kind)
        {
            self.view.approvals.push(prompt.clone());
        }
    }
}

fn is_live(request: &RuntimeRequest) -> bool {
    request.status == "pending"
        && request.response_capability.kind == "live"
        && matches!(
            request.kind.as_str(),
            "command"
                | "file-read"
                | "file-change"
                | "permission"
                | "mcp-elicitation"
                | "user_input"
        )
}
