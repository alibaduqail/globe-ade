//! Effect RpcSerialization.layerJson. Choose the default single-chunk Ack
//! window and complete records, without compact tables or partial text deltas.
mod copy;
mod issues;
mod repository;
use std::{
    collections::HashMap,
    io::ErrorKind,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::terminal::{self, Change as PtyChange, Request as PtyRequest, Target as PtyTarget};
use crate::uploads::{Target as UploadTarget, Upload};
use async_channel::{Receiver, Sender};
use serde::Deserialize;
use serde_json::{Value, json};
use tungstenite::Message;
use uuid::Uuid;

use crate::{
    Command, Config, DiffRequest, Error, Event, FileRequest, FileSave, Provider, Workspace,
    direct::{Descriptor, Session},
    projection::{Detail, ShellState, decode},
};

const IDLE_PING: Duration = Duration::from_secs(5);
const SILENCE_LIMIT: Duration = Duration::from_secs(20);
const REQUEST_LIMIT: Duration = Duration::from_secs(60);
const MAX_IN_FLIGHT: usize = 32;

#[derive(Deserialize)]
#[serde(tag = "_tag", rename_all_fields = "camelCase")]
enum Frame {
    Pong,
    Chunk {
        request_id: String,
        values: Vec<Value>,
    },
    Exit {
        request_id: String,
        exit: Exit,
    },
    Defect,
    ClientProtocolError,
}

#[derive(Deserialize)]
#[serde(tag = "_tag")]
enum Exit {
    Success {
        #[serde(default)]
        value: Value,
    },
    Failure {
        cause: Vec<Value>,
    },
}

#[derive(Deserialize)]
struct ServerConfig {
    environment: Descriptor,
    providers: Vec<Provider>,
    #[serde(default)]
    settings: ServerSettings,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ServerSettings {
    thread_groups_enabled: bool,
}

impl ServerConfig {
    fn checked(value: Value, id: &str) -> Result<Self, Error> {
        let config: Self = decode(value)?;
        if config.environment.environment_id != id {
            return Err(Error::EnvironmentChanged);
        }
        if config.environment.orchestration_protocol_version != Some(2) {
            return Err(Error::Incompatible);
        }
        Ok(config)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Launched {
    thread_id: String,
}

fn uncertain_delivery(reason: &Value) -> bool {
    // The native host can signal unknown delivery in an ordinary RPC failure.
    reason["_tag"] != "Fail"
        || reason["error"]["message"] == "Delivery is uncertain. Check the thread before retrying."
}

enum Call {
    Config,
    WatchModels,
    RefreshModels,
    Archive,
    CopyThread(String),
    ReviewCopy(String),
    GitStatus(crate::Checkout, Uuid),
    Index(Arc<crate::GitStatus>, crate::IndexAction),
    ListRefs(crate::RefQuery, Uuid),
    CheckCommit(crate::git::Commit),
    Commit(crate::git::Progress),
    Shell,
    Thread,
    Diff(DiffRequest),
    Files(FileRequest, Uuid),
    Issues(Uuid, globe_core::git::issues::browse::Query),
    IssueChange(Uuid, globe_core::git::issues::remote::Request),
    SaveFile(FileSave),
    Upload(Box<Upload>),
    Terminal(PtyRequest, PtyTarget),
    Dispatch {
        thread_id: String,
        request_id: Option<String>,
    },
    Launch(Option<String>),
}

impl Call {
    fn method(&self) -> &'static str {
        match self {
            Self::Config | Self::RefreshModels => "server.getConfig",
            Self::WatchModels => "subscribeServerConfig",
            Self::Shell => "orchestration.subscribeShell",
            Self::Archive => "orchestration.getArchivedShellSnapshot",
            Self::CopyThread(_) => "orbit.thread.copy",
            Self::ReviewCopy(_) => "orbit.thread.reviewCopy",
            Self::GitStatus(..) | Self::CheckCommit(_) => "vcs.refreshStatus",
            Self::Index(_, action) => action.method(),
            Self::ListRefs(..) => "vcs.listRefs",
            Self::Commit(_) => "git.runStackedAction",
            Self::Thread => "orchestration.subscribeThread",
            Self::Diff(request) if request.spans_full_thread() => "orchestration.getFullThreadDiff",
            Self::Diff(_) => "orchestration.getTurnDiff",
            Self::Files(request, _) => request.method(),
            Self::Issues(..) => "orbit.issues.browse",
            Self::IssueChange(..) => "orbit.issues.change",
            Self::SaveFile(_) => "projects.writeFile",
            Self::Upload(_) => "assets.persistChatAttachments",
            Self::Terminal(kind, _) => kind.method(),
            Self::Dispatch { .. } => "orchestration.dispatchCommand",
            Self::Launch(_) => "orchestration.launchThread",
        }
    }
}

struct Pending {
    call: Call,
    waiting_since: Option<Instant>,
}

struct Worker<'a> {
    session: Session,
    config: Option<ServerConfig>,
    events: &'a Sender<Event>,
    next_id: u64,
    pending: HashMap<String, Pending>,
    shell: ShellState,
    detail: Option<Detail>,
    history: Option<crate::history::Pending>,
    // Only reads in the current subscription and since its last save may write.
    file_scope: Uuid,
    git_selection: Option<repository::Selection>,
    terminals: terminal::Sessions,
}

pub(super) fn run(
    session: Session,
    commands: &Receiver<Command>,
    events: &Sender<Event>,
) -> Result<(), Error> {
    let mut worker = Worker {
        session,
        config: None,
        events,
        next_id: 0,
        pending: HashMap::new(),
        shell: ShellState::default(),
        detail: None,
        history: None,
        file_scope: Uuid::new_v4(),
        git_selection: None,
        terminals: terminal::Sessions::default(),
    };
    worker.request(Call::Config, json!({}))?;
    let mut last_frame = Instant::now();
    let mut last_ping = last_frame;
    while !commands.is_closed() {
        worker.receive_history()?;
        if worker.shell.sequence.is_some() {
            let mut batch = Vec::new();
            for _ in 0..MAX_IN_FLIGHT {
                let Ok(command) = commands.try_recv() else {
                    break;
                };
                if let Some(Command::Terminal(previous)) = batch.last_mut()
                    && let Command::Terminal(next) = &command
                    && previous.append_input(next)
                {
                    continue;
                }
                batch.push(command);
            }
            for command in batch {
                if commands.is_closed() {
                    break;
                }
                worker.command(command)?;
            }
        }
        match worker.session.socket.read() {
            Ok(Message::Close(_)) => return Err(Error::Closed),
            Ok(message) => {
                last_frame = Instant::now();
                if message.is_text() || message.is_binary() {
                    let data: Value = serde_json::from_slice(&message.into_data())
                        .map_err(|_| Error::Protocol)?;
                    match data {
                        Value::Array(frames) => {
                            for frame in frames {
                                worker.receive(decode(frame)?)?;
                            }
                        }
                        frame => worker.receive(decode(frame)?)?,
                    }
                }
            }
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) => {}
            Err(_) => return Err(Error::Closed),
        }
        if last_frame.elapsed() > SILENCE_LIMIT
            || worker.pending.values().any(|pending| {
                pending
                    .waiting_since
                    .is_some_and(|start| start.elapsed() > REQUEST_LIMIT)
            })
        {
            return Err(Error::Timeout);
        }
        if last_frame.elapsed() >= IDLE_PING && last_ping.elapsed() >= IDLE_PING {
            worker.write(json!({"_tag":"Ping"}))?;
            last_ping = Instant::now();
        }
    }
    for (id, pending) in &worker.pending {
        if matches!(
            pending.call,
            Call::Shell | Call::Thread | Call::WatchModels | Call::Terminal(PtyRequest::Attach, _)
        ) {
            let _ = worker.session.socket.send(interrupt(id));
        }
    }
    let _ = worker.session.socket.close(None);
    Ok(())
}

fn interrupt(id: &str) -> Message {
    Message::text(json!({"_tag":"Interrupt", "requestId":id}).to_string())
}

impl Worker<'_> {
    fn publish(&self, event: Event) -> Result<(), Error> {
        self.events.send_blocking(event).map_err(|_| Error::Closed)
    }

    fn write(&mut self, frame: Value) -> Result<(), Error> {
        self.session
            .socket
            .send(Message::text(frame.to_string()))
            .map_err(|_| Error::Closed)
    }

    fn request(&mut self, call: Call, payload: Value) -> Result<(), Error> {
        self.next_id += 1;
        let id = self.next_id.to_string();
        self.write(
            json!({"_tag":"Request","id":id,"tag":call.method(),"payload":payload,"headers":[]}),
        )?;
        self.pending.insert(
            id,
            Pending {
                call,
                waiting_since: Some(Instant::now()),
            },
        );
        Ok(())
    }

    fn subscribe_thread(&mut self, thread: Option<String>) -> Result<(), Error> {
        if let Some(id) = self
            .pending
            .iter()
            .find_map(|(id, pending)| matches!(pending.call, Call::Thread).then(|| id.clone()))
        {
            self.pending.remove(&id);
            self.session
                .socket
                .send(interrupt(&id))
                .map_err(|_| Error::Closed)?;
            self.detail = None;
        }
        if let Some(id) = thread {
            self.request(
                Call::Thread,
                json!({"threadId":id, "requestCompletionMarker":true,"acceptBoundedSnapshot":true}),
            )?;
            self.detail = Some(Detail::new(id, self.session.can_remember));
        }
        Ok(())
    }

    fn command(&mut self, command: Command) -> Result<(), Error> {
        if let Command::ReviewCopy {
            environment_id,
            project_id,
            thread_id,
        } = command
        {
            return self.review_copy(environment_id, project_id, thread_id);
        }
        if let Command::CopyThread {
            environment_id,
            project_id,
            copy,
        } = command
        {
            return self.copy_thread(environment_id, project_id, copy);
        }
        if let Command::LoadEarlier(id) = command {
            if let Some(detail) = &mut self.detail
                && detail.view.id == id
                && matches!(
                    detail.view.history,
                    crate::History::Available | crate::History::Failed(_)
                )
            {
                detail.view.history = if self.history.is_some() {
                    crate::History::Failed(Error::Busy)
                } else {
                    match detail.history.start(self.session.history.clone(), id) {
                        Ok(request) => {
                            self.history = Some(request);
                            crate::History::Loading
                        }
                        Err(error) => crate::History::Failed(error),
                    }
                };
                let thread = detail.view.clone();
                self.publish(Event::Thread(thread))?;
            }
            return Ok(());
        }
        if let Command::GitStatus(checkout) = command {
            return self.git_status(checkout);
        }
        if let Command::Index { status, action } = command {
            return self.index_action(status, action);
        }
        if let Command::ListRefs(request) = command {
            return self.list_refs(request);
        }
        if let Command::Commit {
            status,
            paths,
            message,
        } = command
        {
            return self.check_commit(crate::git::Commit {
                status,
                paths,
                message,
            });
        }
        if matches!(command, Command::WatchModels) {
            if self
                .pending
                .values()
                .any(|p| matches!(p.call, Call::WatchModels))
            {
                return Ok(());
            }
            if self.pending.len() >= MAX_IN_FLIGHT {
                return self.publish(Event::Models(Err(Error::Busy)));
            }
            return self.request(
                Call::WatchModels,
                json!({"omitKeybindings":true,"workspaceSnapshotsOnDemand":true}),
            );
        }
        if matches!(command, Command::ReadArchive) {
            if !self.session.threads.archive {
                return self.publish(Event::Archive(Err(Error::Unsupported)));
            }
            if self
                .pending
                .values()
                .any(|p| matches!(p.call, Call::Archive))
            {
                return Ok(());
            }
            if self.pending.len() >= MAX_IN_FLIGHT {
                return self.publish(Event::Archive(Err(Error::Busy)));
            }
            return self.request(Call::Archive, json!({}));
        }
        if matches!(command, Command::RefreshModels) {
            if self
                .pending
                .values()
                .any(|p| matches!(p.call, Call::RefreshModels))
            {
                return Ok(());
            }
            if self.pending.len() >= MAX_IN_FLIGHT {
                return self.publish(Event::Models(Err(Error::Busy)));
            }
            return self.request(Call::RefreshModels, json!({}));
        }
        if let Command::Terminal(command) = command {
            return self.terminal(command);
        }
        if matches!(command, Command::Open(_) | Command::Close) {
            self.file_scope = Uuid::new_v4();
            self.detach_terminal()?;
            return self.subscribe_thread(match command {
                Command::Open(id) => Some(id),
                _ => None,
            });
        }
        if let Command::Issues { request_id, query } = command {
            return self.issues(request_id, query);
        }
        if let Command::IssueChange {
            request_id,
            request,
        } = command
        {
            return self.issue_change(request_id, request);
        }
        if let Command::Files(request) = command {
            let payload = if !self.session.can_read_files {
                Err(Error::PermissionDenied)
            } else if self.pending.len() >= MAX_IN_FLIGHT {
                Err(Error::Busy)
            } else {
                request.payload(&self.shell.view, self.selected())
            };
            return match payload {
                Ok(payload) => self.request(Call::Files(request, self.file_scope), payload),
                Err(error) => self.publish(Event::Files {
                    request,
                    result: Err(error),
                }),
            };
        }
        if let Command::SaveFile(request) = command {
            let payload = self.save_access(&request).and_then(|()| {
                if self.pending.len() >= MAX_IN_FLIGHT || self.git_busy() {
                    return Err(Error::Busy);
                }
                request.payload()
            });
            return match payload {
                Ok(payload) => self.request(Call::SaveFile(request), payload),
                Err(error) => self.publish(Event::FileSaved {
                    request,
                    result: Err(error),
                }),
            };
        }
        if let Command::Diff(request) = command {
            let valid = if self.pending.len() >= MAX_IN_FLIGHT {
                Err(Error::Busy)
            } else {
                self.detail
                    .as_ref()
                    .ok_or(Error::StaleSelection)
                    .and_then(|detail| request.validate(&detail.view))
            };
            if let Err(error) = valid {
                return self.publish(Event::Diff {
                    request,
                    result: Err(error),
                });
            }
            let payload = if request.spans_full_thread() {
                json!({"threadId":request.thread_id,"toTurnCount":request.to_turn_count,"ignoreWhitespace":request.ignore_whitespace})
            } else {
                json!(request)
            };
            return self.request(Call::Diff(request), payload);
        }
        if !self.session.can_operate {
            return self.publish(Event::Error(Error::PermissionDenied));
        }
        if self.pending.len() >= MAX_IN_FLIGHT {
            return self.publish(Event::Error(Error::Busy));
        }
        let command_id = Uuid::new_v4().to_string();
        let (call, payload) = match command {
            Command::Open(_)
            | Command::LoadEarlier(_)
            | Command::WatchModels
            | Command::ReadArchive
            | Command::CopyThread { .. }
            | Command::ReviewCopy { .. }
            | Command::GitStatus(_)
            | Command::Index { .. }
            | Command::ListRefs(_)
            | Command::Commit { .. }
            | Command::RefreshModels
            | Command::Close
            | Command::Diff(_)
            | Command::Files(_)
            | Command::Issues { .. }
            | Command::IssueChange { .. }
            | Command::SaveFile(_)
            | Command::Terminal(_) => {
                return Ok(());
            }
            Command::Queue {
                thread,
                observed,
                change,
            } => {
                let Some(detail) = self
                    .detail
                    .as_ref()
                    .filter(|detail| self.ready_for(&thread) && detail.view.queue == observed)
                else {
                    return self.publish(Event::Error(Error::StaleSelection));
                };
                let payload = match change.payload(&detail.view, &thread, &command_id) {
                    Ok(value) => value,
                    Err(error) => return self.publish(Event::Error(error)),
                };
                (
                    Call::Dispatch {
                        thread_id: thread.id.clone(),
                        request_id: None,
                    },
                    payload,
                )
            }
            Command::Manage { thread, change } => {
                let current = if matches!(change, crate::ThreadChange::Unarchive) {
                    self.shell.archived(&thread)
                } else {
                    self.selected() == Some(&thread.id)
                        && self.shell.view.threads.contains(&thread)
                        && thread.placement.archived_at.is_none()
                };
                if !current {
                    return self.publish(Event::Error(Error::StaleSelection));
                }
                if let crate::ThreadChange::SnoozeTopic { members, .. } = &change
                    && self.shell.view.topic_snooze_members(&thread).as_ref() != Some(members)
                {
                    return self.publish(Event::Error(Error::StaleSelection));
                }
                let payload = match change.payload(self.session.threads, &thread, &command_id) {
                    Ok(payload) => payload,
                    Err(error) => return self.publish(Event::Error(error)),
                };
                (
                    Call::Dispatch {
                        thread_id: thread.id.clone(),
                        request_id: None,
                    },
                    payload,
                )
            }
            Command::Launch {
                project_id,
                title,
                model_selection,
                workspace,
                plan,
                images,
                text,
            } => {
                if !self
                    .shell
                    .view
                    .projects
                    .iter()
                    .any(|p| p.id == project_id && p.archived_at.is_none())
                    || title.trim().is_empty()
                    || model_selection.model.trim().is_empty()
                    || model_selection.instance_id.trim().is_empty()
                {
                    return self.publish(Event::Error(Error::InvalidCommand));
                }
                let strategy = match workspace {
                    Workspace::Root => json!({"type":"root"}),
                    Workspace::Worktree => json!({"type":"worktree","baseRef":"HEAD"}),
                };
                let mut payload = json!({
                    "commandId":command_id, "projectId":project_id, "title":title.trim(),
                    "modelSelection":model_selection, "runtimeMode":"approval-required",
                    "interactionMode": if plan {"plan"} else {"default"}, "workspaceStrategy":strategy, "creationSource":"web",
                });
                if !text.trim().is_empty() || !images.is_empty() {
                    payload["initialMessage"] = json!({"messageId":Uuid::new_v4().to_string(),"text":text,"attachments":[]});
                }
                if !images.is_empty() {
                    if !self.config.as_ref().is_some_and(|config| {
                        model_selection.accepts_attachments(&config.providers)
                    }) {
                        return self.publish(Event::Error(Error::Unsupported));
                    }
                    let Some(project) =
                        self.shell.view.projects.iter().find(|p| p.id == project_id)
                    else {
                        return self.publish(Event::Error(Error::StaleSelection));
                    };
                    return self.upload(UploadTarget::Start(project.clone()), payload, images);
                }
                (Call::Launch(None), payload)
            }
            Command::Send {
                thread,
                model_selection,
                text,
                images,
                steer,
            } => {
                if (text.trim().is_empty() && images.is_empty())
                    || model_selection.as_ref().is_some_and(|m| {
                        m.model.trim().is_empty() || m.instance_id.trim().is_empty()
                    })
                {
                    return self.publish(Event::Error(Error::InvalidCommand));
                }
                let thread_id = thread.id.clone();
                let queue_host_agent =
                    steer.is_none() && thread.active_host_agent(model_selection.as_ref());
                if !self.ready_for(&thread)
                    || (queue_host_agent && !self.can_queue_host_agent(&thread))
                    || ((queue_host_agent || steer.is_some())
                        && model_selection
                            .as_ref()
                            .is_some_and(|model| *model != thread.model_selection))
                    || steer
                        .as_ref()
                        .is_some_and(|target| !self.can_steer(&thread, target, !images.is_empty()))
                {
                    return self.publish(Event::Error(Error::StaleSelection));
                }
                let mut payload = json!({
                    "type":"message.dispatch", "commandId":command_id,
                    "threadId":thread_id, "messageId":Uuid::new_v4().to_string(),
                    "createdBy":"user", "creationSource":"web", "text":text,
                    "attachments":[],
                });
                if let Some(target) = &steer {
                    let (mode, intent) = match target.mode {
                        crate::Steering::Live => ("steer_active", "steer"),
                        crate::Steering::InterruptAndRestart => ("restart_active", "restart"),
                    };
                    payload["dispatchMode"] = json!({"type":mode,"targetRunId":target.run_id});
                    payload["deliveryIntent"] = json!(intent);
                } else if thread.active_run_id.is_some() {
                    payload["dispatchMode"] = json!({"type":"queue_after_active"});
                } else {
                    payload["dispatchMode"] = json!({"type":"start_immediately"});
                    payload["deliveryIntent"] = json!("auto");
                }
                if let Some(model) = model_selection.as_ref().or_else(|| {
                    thread
                        .model_selection
                        .host_agent()
                        .then_some(&thread.model_selection)
                }) {
                    payload["modelSelection"] = json!(model);
                }
                if !images.is_empty() {
                    if !self.config.as_ref().is_some_and(|config| {
                        thread
                            .model_selection
                            .accepts_attachments(&config.providers)
                            && model_selection
                                .as_ref()
                                .is_none_or(|m| m.accepts_attachments(&config.providers))
                    }) {
                        return self.publish(Event::Error(Error::Unsupported));
                    }
                    return self.upload(UploadTarget::Continue(thread, steer), payload, images);
                }
                (
                    Call::Dispatch {
                        thread_id,
                        request_id: None,
                    },
                    payload,
                )
            }
            Command::Interrupt { thread_id, run_id } => {
                if !self.shell.view.threads.iter().any(|thread| {
                    thread.id == thread_id && thread.active_run_id.as_ref() == Some(&run_id)
                }) {
                    return self.publish(Event::Error(Error::StaleSelection));
                }
                let payload = json!({"type":"run.interrupt","commandId":command_id, "threadId":thread_id, "runId":run_id, "holdQueue":true});
                (
                    Call::Dispatch {
                        thread_id,
                        request_id: None,
                    },
                    payload,
                )
            }
            Command::AnswerWithFiles {
                thread_id,
                request,
                drafts,
                files,
            } => {
                if !self.session.can_upload_answers {
                    return self.publish(Event::Error(Error::PermissionDenied));
                }
                if !self.offers_form(&thread_id, &request) {
                    return self.publish(Event::Error(Error::StaleSelection));
                }
                let indices = files
                    .iter()
                    .map(|file| file.info.question)
                    .collect::<Vec<_>>();
                let Some(answers) = request.answers_with_files(&drafts, &indices) else {
                    return self.publish(Event::Error(Error::InvalidCommand));
                };
                let payload = json!({"type":"runtime-request.respond","commandId":command_id,
                    "threadId":thread_id,"requestId":request.request_id,"answers":answers});
                return match Upload::answer(request, self.file_scope, payload, &files) {
                    Ok((next, body)) => self.request(Call::Upload(Box::new(next)), body),
                    Err(error) => self.publish(Event::Error(error)),
                };
            }
            Command::Answer {
                thread_id,
                request,
                drafts,
            } => {
                let request_id = &request.request_id;
                let offered = self
                    .detail
                    .as_ref()
                    .is_some_and(|d| d.view.id == thread_id && d.view.questions.contains(&request));
                if !offered || self.responding(&thread_id, request_id) {
                    return self.publish(Event::Error(Error::StaleSelection));
                }
                let Some(answers) = request.answers(&drafts) else {
                    return self.publish(Event::Error(Error::InvalidCommand));
                };
                let payload = json!({"type":"runtime-request.respond","commandId":command_id,"threadId":thread_id,"requestId":request_id,"answers":answers});
                (
                    Call::Dispatch {
                        thread_id,
                        request_id: Some(request_id.clone()),
                    },
                    payload,
                )
            }
            Command::Respond {
                thread_id,
                request_id,
                decision,
            } => {
                let offered = self.detail.as_ref().is_some_and(|detail| {
                    detail.view.id == thread_id
                        && detail.view.approvals.iter().any(|approval| {
                            approval.id == request_id
                                && approval
                                    .options
                                    .iter()
                                    .any(|option| option.decision == decision)
                        })
                });
                if !offered || self.responding(&thread_id, &request_id) {
                    return self.publish(Event::Error(Error::StaleSelection));
                }
                let payload = json!({"type":"runtime-request.respond","commandId":command_id, "threadId":thread_id, "requestId":request_id, "decision":decision});
                (
                    Call::Dispatch {
                        thread_id,
                        request_id: Some(request_id),
                    },
                    payload,
                )
            }
        };
        self.request(call, payload)
    }

    fn selected(&self) -> Option<&str> {
        self.detail
            .as_ref()
            .filter(|d| d.sequence.is_some())
            .map(|d| d.view.id.as_str())
    }

    fn receive_history(&mut self) -> Result<(), Error> {
        let Some(pending) = &self.history else {
            return Ok(());
        };
        let Some(reply) = pending.poll() else {
            return Ok(());
        };
        let request = self.history.take().ok_or(Error::Protocol)?;
        if let Err(Error::EnvironmentChanged) = reply {
            return Err(Error::EnvironmentChanged);
        }
        if let Some(detail) = &mut self.detail
            && detail.history.accepts(&detail.view, &request)
        {
            if let Err(error) =
                reply.and_then(|page| detail.history.prepend(&mut detail.view, page))
            {
                detail.view.history = crate::History::Failed(error);
            }
            let thread = detail.view.clone();
            self.publish(Event::Thread(thread))?;
        }
        Ok(())
    }

    fn save_access(&self, request: &FileSave) -> Result<(), Error> {
        if !self.session.can_write_files {
            return Err(Error::PermissionDenied);
        }
        if !request.current(self.file_scope, &self.shell.view, self.selected()) {
            return Err(Error::StaleSelection);
        }
        Ok(())
    }

    fn saved(&mut self, request: FileSave, reply: Result<Value, Error>) -> Result<(), Error> {
        let result = self.save_access(&request).and_then(|()| {
            // Retire the old preview even on a refused or malformed reply.
            self.file_scope = Uuid::new_v4();
            request
                .result(reply?, self.file_scope)
                .map(std::sync::Arc::new)
        });
        self.publish(Event::FileSaved { request, result })
    }

    fn can_queue_host_agent(&self, thread: &crate::ThreadSummary) -> bool {
        self.detail
            .as_ref()
            .zip(self.config.as_ref())
            .is_some_and(|(detail, config)| {
                detail.view.can_queue_host_agent(thread, &config.providers)
            })
    }

    fn can_steer(
        &self,
        thread: &crate::ThreadSummary,
        target: &crate::SteeringTarget,
        attachments: bool,
    ) -> bool {
        if target.mode == crate::Steering::InterruptAndRestart
            && thread.active_host_agent(None)
            && !self.can_queue_host_agent(thread)
        {
            return false;
        }
        self.detail
            .as_ref()
            .and_then(|d| d.view.steering_target(thread, target.mode, attachments))
            .as_ref()
            == Some(target)
    }

    fn ready_for(&self, thread: &crate::ThreadSummary) -> bool {
        self.detail.as_ref().is_some_and(|d| {
            d.view.id == thread.id
                && d.sequence.is_some()
                && d.view.questions.is_empty()
                && d.view.approvals.is_empty()
        }) && self.shell.view.threads.iter().any(|t| {
            t.id == thread.id
                && t.project_id == thread.project_id
                && t.runtime_mode == thread.runtime_mode
                && t.interaction_mode == thread.interaction_mode
                && t.active_run_id == thread.active_run_id
                && t.status == thread.status
                && t.latest_run_stop_requested == thread.latest_run_stop_requested
                && t.active_provider_thread_id == thread.active_provider_thread_id
                && t.model_selection == thread.model_selection
                && t.branch == thread.branch
                && t.worktree_path == thread.worktree_path
        })
    }

    fn upload(
        &mut self,
        target: UploadTarget,
        payload: Value,
        images: Vec<crate::UploadImage>,
    ) -> Result<(), Error> {
        if !self.session.can_upload_images
            || (!self.session.can_upload_files && images.iter().any(crate::UploadImage::is_file))
        {
            return self.publish(Event::Error(Error::PermissionDenied));
        }
        match Upload::prepare(target, payload, images) {
            Ok((next, body)) => self.request(Call::Upload(Box::new(next)), body),
            Err(error) => self.publish(Event::Error(error)),
        }
    }

    fn dispatch_uploaded(&mut self, upload: Upload, value: Value) -> Result<(), Error> {
        let call = match &upload.target {
            UploadTarget::Answer { request, scope, .. }
                if self.session.can_upload_answers
                    && *scope == self.file_scope
                    && self.offers_form(upload.thread_id(), request) =>
            {
                Call::Dispatch {
                    thread_id: upload.thread_id().to_owned(),
                    request_id: Some(request.request_id.clone()),
                }
            }
            UploadTarget::Start(project)
                if self.shell.view.projects.iter().any(|p| {
                    p.id == project.id
                        && p.archived_at.is_none()
                        && p.workspace_root == project.workspace_root
                }) =>
            {
                Call::Launch(Some(upload.thread_id().to_owned()))
            }
            UploadTarget::Continue(thread, steer)
                if self.ready_for(thread)
                    && steer
                        .as_ref()
                        .is_none_or(|target| self.can_steer(thread, target, true)) =>
            {
                Call::Dispatch {
                    thread_id: thread.id.clone(),
                    request_id: None,
                }
            }
            _ => return self.publish(Event::Error(Error::StaleSelection)),
        };
        match upload.finish(value) {
            Ok(payload) => self.request(call, payload),
            Err(error) => self.publish(Event::Error(error)),
        }
    }

    fn detach_terminal(&mut self) -> Result<(), Error> {
        self.terminals.detached();
        if let Some(id) = self.pending.iter().find_map(|(id, pending)| {
            matches!(pending.call, Call::Terminal(PtyRequest::Attach, _)).then(|| id.clone())
        }) {
            self.pending.remove(&id);
            self.session
                .socket
                .send(interrupt(&id))
                .map_err(|_| Error::Closed)?;
        }
        Ok(())
    }

    fn terminal(&mut self, command: terminal::Command) -> Result<(), Error> {
        let target = command.target().clone();
        let operation = command.request();
        if operation == PtyRequest::Detach {
            if self.terminals.active() == Some(&target) {
                self.detach_terminal()?;
            }
            return Ok(());
        }
        if matches!(&command, terminal::Command::Attach { resume: true, .. })
            && self.terminals.active() == Some(&target)
        {
            // A prior detach could have lost its place in a full local queue.
            // Replacing the subscription never recreates the process.
            self.detach_terminal()?;
        }
        let selected = self
            .detail
            .as_ref()
            .filter(|d| d.sequence.is_some())
            .map(|d| d.view.id.as_str());
        let payload = if !self.session.can_use_terminal {
            Err(Error::PermissionDenied)
        } else if self.pending.len() >= MAX_IN_FLIGHT {
            Err(Error::Busy)
        } else {
            self.terminals.prepare(command, &self.shell.view, selected)
        };
        match payload {
            Ok(payload) => self.request(Call::Terminal(operation, target), payload),
            Err(error) => self.publish(target.update(PtyChange::Failed(error))),
        }
    }

    fn terminal_exit(
        &mut self,
        operation: PtyRequest,
        target: PtyTarget,
        error: Option<Error>,
    ) -> Result<(), Error> {
        if operation == PtyRequest::Attach {
            if self.terminals.active() != Some(&target) {
                return Ok(());
            }
            self.terminals.detached();
        }
        if let Some(error) = error {
            return self.publish(target.update(PtyChange::Failed(error)));
        }
        match operation {
            PtyRequest::Attach => {
                self.publish(target.update(PtyChange::Failed(Error::SubscriptionEnded)))
            }
            PtyRequest::Close => {
                if self.terminals.active() == Some(&target) {
                    self.detach_terminal()?;
                }
                self.terminals.closed(&target);
                self.publish(target.update(PtyChange::Closed))
            }
            _ => Ok(()),
        }
    }

    fn offers_form(&self, thread: &str, request: &Arc<crate::Questions>) -> bool {
        self.session.can_operate
            && self.selected() == Some(thread)
            && self
                .detail
                .as_ref()
                .is_some_and(|d| d.view.questions.first() == Some(request))
            && !self.responding(thread, &request.request_id)
    }

    fn responding(&self, thread: &str, request: &str) -> bool {
        self.pending.values().any(|p| match &p.call {
            Call::Dispatch {
                thread_id,
                request_id: Some(id),
            } => thread_id == thread && id == request,
            Call::Upload(upload) => {
                upload.thread_id() == thread
                    && matches!(&upload.target,
                UploadTarget::Answer { request: form, .. } if form.request_id == request)
            }
            _ => false,
        })
    }

    fn thread_ended(&mut self, error: Error) -> Result<(), Error> {
        let detail = self.detail.take().ok_or(Error::Protocol)?;
        self.file_scope = Uuid::new_v4();
        self.detach_terminal()?;
        self.publish(Event::ThreadEnded {
            thread_id: detail.view.id,
            error,
        })
    }

    fn update_config(&mut self, opening: bool) -> Result<(), Error> {
        let config = self.config.as_ref().ok_or(Error::Protocol)?;
        let enabled = config.settings.thread_groups_enabled;
        let changed = self.shell.set_groups_enabled(enabled);
        let grouping =
            self.session.can_operate && config.environment.capabilities.thread_groups && enabled;
        if !opening && !changed && self.session.threads.grouping == grouping {
            return Ok(());
        }
        self.session.threads.show_groups = enabled;
        self.session.threads.grouping = grouping;
        self.publish(Event::Config(Config {
            environment_id: config.environment.environment_id.clone(),
            label: config.environment.label.clone(),
            server_version: config.environment.server_version.clone(),
            can_operate: self.session.can_operate,
            can_read_files: self.session.can_read_files,
            can_read_issues: self.session.can_read_issues,
            can_edit_issues: self.session.can_edit_issues,
            can_write_files: self.session.can_write_files,
            can_read_git: self.session.can_read_git,
            can_write_git: self.session.can_write_git,
            can_upload_images: self.session.can_upload_images,
            can_upload_files: self.session.can_upload_files,
            can_upload_answers: self.session.can_upload_answers,
            can_use_terminal: self.session.can_use_terminal,
            threads: self.session.threads,
            providers: config.providers.clone(),
        }))?;
        if !opening && changed {
            self.publish(Event::Shell(self.shell.view.clone()))?;
            if self.shell.archive_open() {
                self.command(Command::ReadArchive)?;
            }
        }
        Ok(())
    }

    fn receive(&mut self, frame: Frame) -> Result<(), Error> {
        match frame {
            Frame::Pong => Ok(()),
            Frame::Defect | Frame::ClientProtocolError => Err(Error::Protocol),
            Frame::Exit { request_id, exit } => self.exit(&request_id, exit),
            Frame::Chunk { request_id, values } => {
                // An interrupted subscription can have one last chunk in flight.
                let Some(pending) = self.pending.get_mut(&request_id) else {
                    return Ok(());
                };
                let mut changed = false;
                let mut closed = None;
                let mut refresh = None;
                let event = match &mut pending.call {
                    Call::Commit(progress) => {
                        pending.waiting_since = Some(Instant::now());
                        progress.apply(values)
                    }
                    Call::WatchModels => {
                        let config = self.config.as_mut().ok_or(Error::Protocol)?;
                        let mut models = false;
                        for mut update in values {
                            if update["version"] != 1 {
                                return Err(Error::Protocol);
                            }
                            match update["type"].as_str() {
                                Some("snapshot") => {
                                    *config = ServerConfig::checked(
                                        update["config"].take(),
                                        &self.session.environment_id,
                                    )?;
                                    pending.waiting_since = None;
                                    models = true;
                                }
                                Some("providerStatuses") if pending.waiting_since.is_none() => {
                                    config.providers =
                                        decode(update["payload"]["providers"].take())?;
                                    models = true;
                                }
                                Some("settingsUpdated") if pending.waiting_since.is_none() => {
                                    if let Some(settings) = update["payload"].get_mut("settings") {
                                        config.settings = decode(settings.take())?;
                                    }
                                }
                                Some(_) => {}
                                None => return Err(Error::Protocol),
                            }
                        }
                        let event = models.then(|| Event::Models(Ok(config.providers.clone())));
                        self.update_config(false)?;
                        event
                    }
                    Call::Shell => {
                        let mut checkout = self
                            .detail
                            .as_ref()
                            .filter(|_| self.session.can_write_files || self.session.can_read_git)
                            .and_then(|d| self.shell.view.checkout(&d.view.id));
                        for value in values {
                            if !self.shell.apply(value)? {
                                continue;
                            }
                            changed = true;
                            if self.git_selection.as_ref().is_some_and(|git| {
                                let selected = checkout.as_ref().map(|c| c.thread_id.as_str());
                                !git.checkout.git_current(&self.shell.view, selected)
                            }) {
                                self.git_selection = None;
                            }
                            // A checkout can move away and back within one batch.
                            if let Some(old) = &checkout
                                && self.shell.view.checkout(&old.thread_id).as_ref() != Some(old)
                            {
                                self.file_scope = Uuid::new_v4();
                                checkout = None;
                            }
                        }
                        if self.shell.sequence.is_some() {
                            pending.waiting_since = None;
                        }
                        changed.then(|| Event::Shell(self.shell.view.clone()))
                    }
                    Call::Thread => {
                        let detail = self.detail.as_mut().ok_or(Error::Protocol)?;
                        for value in values {
                            changed |= detail.apply(value)?;
                        }
                        if detail.sequence.is_some() {
                            pending.waiting_since = None;
                        }
                        if detail.needs_snapshot {
                            refresh = Some(detail.view.id.clone());
                        }
                        changed.then(|| Event::Thread(detail.view.clone()))
                    }
                    Call::Terminal(PtyRequest::Attach, target) => {
                        pending.waiting_since = None;
                        for value in values {
                            // A clear can cut an escape sequence in half. Replay
                            // its prefix after clearing, as the web client does.
                            let prefix = (value["type"] == "cleared")
                                .then(|| {
                                    value["pendingControlSequence"].as_str().map(str::to_owned)
                                })
                                .flatten();
                            if let Some(update) = self.terminals.apply(target, value)? {
                                if matches!(update, PtyChange::Closed) {
                                    closed = Some(target.clone());
                                }
                                self.events
                                    .send_blocking(target.update(update))
                                    .map_err(|_| Error::Closed)?;
                                if let Some(prefix) = prefix.filter(|s| !s.is_empty()) {
                                    self.events
                                        .send_blocking(target.update(PtyChange::Output(prefix)))
                                        .map_err(|_| Error::Closed)?;
                                }
                            }
                        }
                        None
                    }
                    _ => return Err(Error::Protocol),
                };
                if let Some(closed) = closed {
                    // A close also has its own unary reply. The stream has
                    // already told the UI, so retire the original requests
                    // before another attach can reuse this target.
                    self.pending.retain(|_, pending| {
                        !matches!(&pending.call, Call::Terminal(_, target) if *target == closed)
                    });
                }
                if let Some(event) = event {
                    self.publish(event)?;
                }
                self.write(json!({"_tag":"Ack","requestId":request_id}))?;
                if let Some(thread) = refresh {
                    self.history = None;
                    self.subscribe_thread(Some(thread))?;
                }
                Ok(())
            }
        }
    }

    fn exit(&mut self, id: &str, exit: Exit) -> Result<(), Error> {
        let Some(pending) = self.pending.remove(id) else {
            return Ok(());
        };
        let value = match exit {
            Exit::Success { value } => value,
            Exit::Failure { cause } => {
                let error = if cause
                    .iter()
                    .any(|reason| reason["error"]["_tag"] == "EnvironmentAuthorizationError")
                {
                    Error::PermissionDenied
                } else if let Call::IssueChange(_, request) = &pending.call {
                    issues::change_failure(request, &cause)
                } else if matches!(
                    pending.call,
                    Call::Dispatch { .. } | Call::Launch(_) | Call::CopyThread(_)
                ) && (cause.is_empty() || cause.iter().any(uncertain_delivery))
                {
                    Error::Uncertain
                } else if matches!(pending.call, Call::Commit(_) | Call::Index(..)) {
                    match cause
                        .first()
                        .and_then(|r| r["error"]["orbitFailure"].as_str())
                    {
                        Some("stale") => Error::StaleSelection,
                        Some("busy") => Error::Busy,
                        Some("unknown") => Error::Uncertain,
                        Some("unsupported") => Error::Unsupported,
                        _ if cause.first().is_none_or(|r| r["_tag"] != "Fail") => Error::Uncertain,
                        _ => Error::Rejected,
                    }
                } else {
                    Error::Rejected
                };
                return match pending.call {
                    Call::Config | Call::Shell => Err(error),
                    Call::RefreshModels | Call::WatchModels => {
                        self.publish(Event::Models(Err(error)))
                    }
                    Call::Archive => self.publish(Event::Archive(Err(error))),
                    Call::CopyThread(_) => self.publish(Event::Copied(Err(error))),
                    Call::ReviewCopy(_) => self.publish(Event::CopyReview(Err(error))),
                    Call::GitStatus(checkout, scope) => {
                        self.git_status_received(checkout, scope, Err(error))
                    }
                    Call::Index(status, action) => self.index_result(status, action, Err(error)),
                    Call::ListRefs(request, scope) => {
                        self.refs_received(request, scope, Err(error))
                    }
                    Call::CheckCommit(commit) => self.commit_if_current(commit, Err(error)),
                    Call::Commit(mut progress) => progress
                        .finish(Err(error))
                        .map_or(Ok(()), |event| self.publish(event)),
                    Call::Terminal(operation, target) => {
                        self.terminal_exit(operation, target, Some(error))
                    }
                    Call::Issues(request_id, _) => self.publish(Event::Issues {
                        request_id,
                        result: Err(error),
                    }),
                    Call::IssueChange(request_id, _) => self.publish(Event::IssueChange {
                        request_id,
                        result: Err(error),
                    }),
                    Call::Files(request, _) => self.publish(Event::Files {
                        request,
                        result: Err(error),
                    }),
                    Call::SaveFile(request) => {
                        let error = if error == Error::Rejected
                            && cause.iter().any(|reason| {
                                let error = &reason["error"];
                                error["_tag"] == "ProjectWriteFileError"
                                    && error["failure"] == "changed_on_disk"
                            }) {
                            Error::FileChanged
                        } else {
                            error
                        };
                        self.saved(request, Err(error))
                    }
                    Call::Diff(request) => self.publish(Event::Diff {
                        request,
                        result: Err(error),
                    }),
                    Call::Thread => self.thread_ended(error),
                    _ => self.publish(Event::Error(error)),
                };
            }
        };
        match pending.call {
            Call::Config | Call::RefreshModels => {
                let config = ServerConfig::checked(value, &self.session.environment_id)?;
                let environment = &config.environment;
                self.session.can_write_files &= environment.supports_file_saves();
                self.session.can_read_git &=
                    environment.capabilities.vcs_branch_status || self.session.can_write_git;
                if matches!(pending.call, Call::RefreshModels) {
                    let event = Event::Models(Ok(config.providers.clone()));
                    self.config = Some(config);
                    self.update_config(false)?;
                    return self.publish(event);
                }
                self.session.can_upload_images =
                    self.session.can_operate && environment.capabilities.attachment_uploads;
                self.session.can_upload_files &= self.session.can_upload_images;
                self.session.can_upload_answers &=
                    self.session.can_upload_images && environment.capabilities.question_attachments;
                // Full protocol-2 environments advertise inline message context.
                // A project-only listener can expose individual operations instead.
                self.session.threads = crate::ThreadFeatures {
                    rename: environment.capabilities.inline_message_context
                        || environment.capabilities.thread_pinning,
                    archive: environment.capabilities.inline_message_context,
                    visits: environment.capabilities.thread_visited_tracking,
                    pinning: environment.capabilities.thread_pinning,
                    show_groups: false,
                    grouping: false,
                    settlement: environment.capabilities.thread_settlement,
                    snooze: environment.capabilities.thread_snooze,
                    topic_snooze: self.session.threads.topic_snooze,
                    portable_copy: self.session.threads.portable_copy,
                };
                self.config = Some(config);
                self.update_config(true)?;
                self.request(Call::Shell, json!({"requestCompletionMarker":true}))
            }
            Call::Shell => Err(Error::SubscriptionEnded),
            Call::GitStatus(checkout, scope) => {
                self.git_status_received(checkout, scope, Ok(value))
            }
            Call::Index(status, action) => self.index_result(status, action, Ok(value)),
            Call::ListRefs(request, scope) => self.refs_received(request, scope, Ok(value)),
            Call::CheckCommit(commit) => self.commit_if_current(commit, Ok(value)),
            Call::Commit(mut progress) => progress
                .finish(Err(Error::Uncertain))
                .map_or(Ok(()), |event| self.publish(event)),
            Call::WatchModels => self.publish(Event::Models(Err(Error::SubscriptionEnded))),
            Call::Archive => {
                let archive = self.shell.archive(value);
                self.publish(Event::Archive(archive))
            }
            Call::Upload(upload) => self.dispatch_uploaded(*upload, value),
            Call::Terminal(operation, target) => self.terminal_exit(operation, target, None),
            Call::Issues(request_id, query) => self.issues_received(request_id, query, value),
            Call::IssueChange(request_id, request) => {
                self.issue_change_received(request_id, &request, value)
            }
            Call::Files(request, scope) => {
                let result = if scope == self.file_scope
                    && request.checkout.current(&self.shell.view, self.selected())
                {
                    request.result(value, scope).map(std::sync::Arc::new)
                } else {
                    Err(Error::StaleSelection)
                };
                self.publish(Event::Files { request, result })
            }
            Call::SaveFile(request) => self.saved(request, Ok(value)),
            Call::Diff(request) => {
                let result = self
                    .detail
                    .as_ref()
                    .ok_or(Error::StaleSelection)
                    .and_then(|detail| request.validate(&detail.view))
                    .and_then(|()| request.result(value))
                    .map(std::sync::Arc::new);
                self.publish(Event::Diff { request, result })
            }
            Call::Thread => self.thread_ended(Error::SubscriptionEnded),
            Call::Dispatch {
                thread_id,
                request_id,
            } => {
                if !value["sequence"].is_u64() || value.get("relativePath").is_some() {
                    return self.publish(Event::Error(Error::Uncertain));
                }
                if let Some(id) = request_id
                    && let Some(detail) = self.detail.as_mut().filter(|d| d.view.id == thread_id)
                    && detail.answered(&id)
                {
                    let view = detail.view.clone();
                    self.publish(Event::Thread(view))?;
                }
                self.publish(Event::Accepted { thread_id })
            }
            Call::CopyThread(id) => self.copied(id, value),
            Call::ReviewCopy(id) => self.copy_reviewed(id, value),
            Call::Launch(expected) => match decode::<Launched>(value) {
                Ok(Launched { thread_id })
                    if !thread_id.trim().is_empty()
                        && expected.is_none_or(|id| id == thread_id) =>
                {
                    self.publish(Event::Launched(thread_id))
                }
                _ => self.publish(Event::Error(Error::Uncertain)),
            },
        }
    }
}
