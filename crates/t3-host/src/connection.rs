//! One task drives each socket, pending engine acknowledgements and the
//! subscriptions that socket owns. A blocked peer never owns an engine lock.
mod dispatch;
mod feeds;
mod frames;
mod widgets;

use crate::{
    Fault, Shared, files,
    projection::{queries, search},
    terminal,
    transport::{self, Socket},
    uploads, vcs,
};
use async_io::Timer;
use async_tungstenite::tungstenite::Message;
pub(crate) use dispatch::Receipts;
use feeds::{Progress, Subscription};
use frames::{Frame, Method, RequestId};
use futures_lite::{FutureExt, Stream, future::poll_fn};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::{future::Future, pin::Pin, sync::Arc, task::Poll, time::Duration};
pub(crate) use widgets::list as home_widgets;

const MAX_BATCH: usize = 32;
const MAX_ACTIVE: usize = 12;

enum Reply {
    Value(Value),
    Watch(Subscription, Vec<Value>),
}

type Job = Pin<Box<dyn Future<Output = Result<Reply, Fault>>>>;

enum Stage {
    Pending(Job),
    Subscribed(Subscription),
}

struct Active {
    method: Method,
    stage: Stage,
}

/// Materialize at most one upload at a time across the entire listener.
/// Dropping an interrupted request also frees its place.
pub(crate) struct Uploading(Arc<Shared>);

impl Uploading {
    pub(crate) fn acquire(shared: Arc<Shared>) -> Option<Self> {
        if shared.uploading.swap(true, Ordering::Acquire) {
            return None;
        }
        Some(Self(shared))
    }
}

impl Drop for Uploading {
    fn drop(&mut self) {
        self.0.uploading.store(false, Ordering::Release);
    }
}

struct Peer {
    socket: Socket,
    shared: Arc<Shared>,
    edits: Option<files::Edits>,
    // A JSON batch can contain consecutive terminal writes. Poll new jobs
    // in wire order so they enter the session mailbox in that order.
    calls: IndexMap<RequestId, Active>,
}

enum Wake {
    Frame(Message),
    Finished(RequestId, Box<Result<Reply, Fault>>),
    Changed(RequestId, Progress),
    End,
}

pub(super) async fn run(shared: Arc<Shared>, socket: Socket) {
    let mut peer = Peer {
        socket,
        edits: shared.access.edit_files.then(files::Edits::default),
        shared,
        calls: IndexMap::new(),
    };
    let _ = peer.run().await;
}

async fn execute(
    shared: Arc<Shared>,
    edits: Option<files::Edits>,
    method: Method,
    payload: Value,
) -> Result<Reply, Fault> {
    if !payload.is_object() {
        return Err(Fault::Invalid);
    }
    let space = shared.space().ok_or(Fault::Denied)?;
    let marker = payload["requestCompletionMarker"] == true;
    let stream = |feed, snapshot| {
        let mut values = vec![snapshot];
        if marker {
            values.push(json!({"kind":"synchronized","eventLogId":shared.environment}));
        }
        Reply::Watch(feed, values)
    };
    match method {
        Method::Probe => Ok(Reply::Value(json!({"serverTime": crate::config::now()}))),
        Method::Config => Ok(Reply::Value(shared.config(&space, &shared.providers()))),
        Method::Settings => Ok(Reply::Value(shared.settings())),
        Method::RefreshProviders(_) => shared.refresh_providers(&space, &payload).map(Reply::Value),
        Method::RuntimeLimits => Ok(Reply::Value(shared.runtime_limits(&space, &payload))),
        Method::ConfigStream => {
            let (feed, snapshot) = Subscription::config(&shared, &space);
            Ok(Reply::Watch(feed, vec![snapshot]))
        }
        Method::Lifecycle => Ok(Reply::Watch(
            Subscription::listening(),
            shared.lifecycle(&space),
        )),
        // Desktop clone jobs are outside the project share. The web client
        // watches this stream for the whole connection, including read-only sessions.
        Method::ProjectClones => Ok(Reply::Watch(Subscription::listening(), vec![json!([])])),
        Method::HomeWidgets => widgets::subscribe(shared).await,
        Method::App(action, _) => crate::apps::execute(&shared, action, payload)
            .await
            .map(Reply::Value),
        Method::WorkflowCapabilities | Method::Workflow => crate::workflows::direct(
            &shared,
            &space,
            payload,
            matches!(method, Method::WorkflowCapabilities),
        )
        .await
        .map(Reply::Value),
        Method::ChangeWidget(change) => widgets::change(&shared, change, payload)
            .await
            .map(Reply::Value),
        Method::Shell => {
            let (feed, snapshot) = Subscription::shell(&shared, &space).await?;
            Ok(stream(feed, snapshot))
        }
        Method::ThreadTitles | Method::ThreadLinks => queries::links(
            &shared,
            &space,
            &payload,
            matches!(method, Method::ThreadLinks),
        )
        .map(Reply::Value),
        Method::ThreadFamily(id) => Ok(Reply::Value(queries::family(&shared, &space, &id))),
        Method::SearchThreads => search::project(&shared, space, payload)
            .await
            .map(Reply::Value),
        Method::Find { thread, stream } => {
            let result = search::thread(&shared, space, &thread, payload).await?;
            Ok(if stream {
                Reply::Watch(Subscription::finished(), vec![result])
            } else {
                Reply::Value(result)
            })
        }
        Method::Thread(id) => {
            let bounded = payload["acceptBoundedSnapshot"] == true;
            let (feed, snapshot) = Subscription::detail(&shared, &id, bounded).await?;
            Ok(stream(feed, snapshot))
        }
        Method::Projection(id) => queries::projection(&shared, &id, &payload)
            .await
            .map(Reply::Value),
        Method::TurnItem(id) => queries::item(&shared, &id, &payload)
            .await
            .map(Reply::Value),
        Method::Vcs(kind @ (vcs::Method::SubscribeBranch | vcs::Method::SubscribeStatus), _) => {
            let initial = vcs::query(&shared, kind, payload.clone()).await?;
            let feed = Subscription::vcs(shared, kind, payload, initial.clone());
            Ok(Reply::Watch(feed, vec![initial]))
        }
        Method::Vcs(kind, _) => vcs::query(&shared, kind, payload).await.map(Reply::Value),
        Method::Git(kind, _) => {
            let mut values = vcs::write(&shared, kind, payload).await?;
            if kind == vcs::Write::Commit {
                Ok(Reply::Watch(Subscription::finished(), values))
            } else {
                values.pop().map(Reply::Value).ok_or(Fault::Unknown)
            }
        }
        Method::IssueChange => crate::issues::change(&shared, space, payload)
            .await
            .map(Reply::Value),
        Method::Read(read) => read
            .run(&shared, space, payload, edits)
            .await
            .map(Reply::Value),
        Method::SaveFile => {
            let edits = edits.ok_or(Fault::Denied)?;
            let engine = shared.engine.clone();
            shared
                .reads
                .perform(move |stop| edits.save(&engine, &space, payload, stop))
                .await
                .map(Reply::Value)
        }
        Method::TerminalMetadata => {
            let (feed, snapshot) = Subscription::terminal_metadata(&shared, &space)?;
            Ok(Reply::Watch(feed, vec![snapshot]))
        }
        Method::Terminal(call) => {
            let open = call.snapshot_only();
            let request = call.request(payload)?;
            let thread = request.thread.clone();
            match terminal::execute(&shared, request).await? {
                terminal::Reply::Done => Ok(Reply::Value(Value::Null)),
                terminal::Reply::Attached { mut snapshot, .. } if open => {
                    Ok(Reply::Value(snapshot["snapshot"].take()))
                }
                terminal::Reply::Attached { snapshot, events } => {
                    let subscription = Subscription::terminal(&shared, thread, &snapshot, events)?;
                    Ok(Reply::Watch(subscription, vec![snapshot]))
                }
            }
        }
        Method::ReviewCopy => crate::operations::copy::review(&shared, space, payload)
            .await
            .map(Reply::Value),
        Method::CopyThread => crate::operations::copy::import(&shared, space, payload)
            .await
            .map(Reply::Value),
        Method::Guest(call) => {
            let proposer = shared.proposer.clone().ok_or(Fault::Denied)?;
            match call {
                crate::guest::Call::Watch => {
                    let (snapshot, changes) = proposer.watch()?;
                    Ok(Reply::Watch(
                        Subscription::snapshots(changes),
                        vec![snapshot],
                    ))
                }
                crate::guest::Call::Propose => {
                    proposer.propose(&shared, payload).await.map(Reply::Value)
                }
                crate::guest::Call::Withdraw => proposer.withdraw(payload).map(Reply::Value),
            }
        }
        Method::Launch(_) | Method::Dispatch { .. } => {
            let launch = matches!(method, Method::Launch(_));
            let value = dispatch::change(&shared, launch, payload).await?;
            Ok(Reply::Value(value))
        }
        // Uploads use the size-limited decoder before a job is created.
        Method::Upload | Method::Unknown => Err(Fault::Unsupported),
    }
}

impl Peer {
    async fn run(&mut self) -> Result<(), ()> {
        loop {
            if self
                .calls
                .values()
                .any(|c| matches!(&c.stage,Stage::Subscribed(s) if s.overdue()))
            {
                return Err(());
            }
            match self.next().await {
                Wake::End => return Ok(()),
                Wake::Frame(frame) => self.frame(frame).await?,
                Wake::Finished(id, result) => {
                    let Some(call) = self.calls.shift_remove(&id) else {
                        continue;
                    };
                    if result.is_ok()
                        && let Method::Vcs(vcs::Method::Status | vcs::Method::Branch, cwd)
                        | Method::Git(
                            vcs::Write::Commit
                            | vcs::Write::CommitStaged
                            | vcs::Write::Stage
                            | vcs::Write::Unstage,
                            cwd,
                        ) = &call.method
                    {
                        for active in self.calls.values() {
                            if let Method::Vcs(_, other) = &active.method
                                && other == cwd
                                && let Stage::Subscribed(feed) = &active.stage
                            {
                                feed.refresh_vcs();
                            }
                        }
                    }
                    match *result {
                        Ok(Reply::Value(response)) => {
                            if matches!(call.method, Method::RefreshProviders(_)) {
                                for active in self.calls.values_mut() {
                                    if let Stage::Subscribed(feed) = &mut active.stage {
                                        feed.refresh_config();
                                    }
                                }
                            }
                            self.write(frames::success(&id, response)).await?
                        }
                        Ok(Reply::Watch(mut subscription, initial)) => {
                            self.write(frames::chunk(&id, initial)).await?;
                            subscription.sent();
                            self.calls.insert(
                                id,
                                Active {
                                    method: call.method,
                                    stage: Stage::Subscribed(subscription),
                                },
                            );
                        }
                        Err(fault) => {
                            self.write(call.method.failure(&id, &self.shared.project, fault))
                                .await?
                        }
                    }
                }
                Wake::Changed(id, Progress::Finished) => {
                    self.calls.shift_remove(&id);
                    self.write(frames::success(&id, Value::Null)).await?;
                }
                Wake::Changed(id, progress) => {
                    let Some(Active {
                        stage: Stage::Subscribed(subscription),
                        method,
                    }) = self.calls.get_mut(&id)
                    else {
                        continue;
                    };
                    match subscription.changed(&self.shared, progress).await {
                        Ok(values) if !values.is_empty() => {
                            subscription.sent();
                            self.write(frames::chunk(&id, values)).await?;
                        }
                        Err(fault) => {
                            let frame = method.failure(&id, &self.shared.project, fault);
                            self.calls.shift_remove(&id);
                            self.write(frame).await?;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    async fn next(&mut self) -> Wake {
        poll_fn(|cx| {
            for (id, call) in &mut self.calls {
                if let Stage::Pending(job) = &mut call.stage
                    && let Poll::Ready(result) = job.as_mut().poll(cx)
                {
                    return Poll::Ready(Wake::Finished(id.clone(), Box::new(result)));
                }
            }
            if let Poll::Ready(frame) = Pin::new(&mut self.socket).poll_next(cx) {
                return Poll::Ready(match frame {
                    Some(Ok(message)) => Wake::Frame(message),
                    _ => Wake::End,
                });
            }
            for (id, call) in &mut self.calls {
                if let Stage::Subscribed(subscription) = &mut call.stage
                    && let Poll::Ready(progress) = subscription.poll(cx)
                {
                    return Poll::Ready(Wake::Changed(id.clone(), progress));
                }
            }
            Poll::Pending
        })
        .or(async {
            Timer::after(Duration::from_secs(90)).await;
            Wake::End
        })
        .await
    }

    async fn frame(&mut self, frame: Message) -> Result<(), ()> {
        match frame {
            Message::Text(_) | Message::Binary(_) => {
                let data = frame.into_data();
                if data.len() > transport::MAX_FRAME {
                    let (id, payload) = frames::large_upload(&data)?;
                    return self.image(id, payload).await;
                }
                let body: Value = serde_json::from_slice(&data).map_err(|_| ())?;
                match body {
                    Value::Array(items) if items.len() <= MAX_BATCH => {
                        for item in items {
                            self.process(serde_json::from_value(item).map_err(|_| ())?)
                                .await?;
                        }
                    }
                    value => {
                        self.process(serde_json::from_value(value).map_err(|_| ())?)
                            .await?
                    }
                }
                Ok(())
            }
            Message::Ping(bytes) => self.send(Message::Pong(bytes)).await,
            Message::Pong(_) => Ok(()),
            _ => Err(()),
        }
    }

    async fn process(&mut self, frame: Frame) -> Result<(), ()> {
        match frame {
            Frame::Ping => self.write(json!({"_tag":"Pong"})).await,
            Frame::Ack { request_id } => {
                if let Some(Active {
                    stage: Stage::Subscribed(feed),
                    ..
                }) = self.calls.get_mut(&request_id)
                {
                    feed.ack();
                }
                Ok(())
            }
            Frame::Interrupt { request_id } => {
                if self.calls.shift_remove(&request_id).is_some() {
                    self.write(frames::interrupted(&request_id)).await?;
                }
                Ok(())
            }
            Frame::Request {
                id,
                tag,
                mut payload,
            } => {
                if !id.valid() || self.calls.contains_key(&id) {
                    return Err(());
                }
                let method = Method::of(&tag, &payload);
                if matches!(method, Method::Upload) {
                    let data = serde_json::to_vec(&payload).map_err(|_| ())?;
                    return self.image(id, &data).await;
                }
                if matches!(method, Method::Terminal(_) | Method::TerminalMetadata)
                    && !self.shared.access.terminal
                {
                    return self
                        .write(method.failure(&id, &self.shared.project, Fault::Denied))
                        .await;
                }
                if self.calls.len() >= MAX_ACTIVE {
                    return self
                        .write(method.failure(&id, &self.shared.project, Fault::Busy))
                        .await;
                }
                // Single web keystrokes omit expectedPid. Only a live attach
                // on this socket can identify the process for the worker.
                if let Method::Terminal(input) = &method
                    && payload.get("expectedPid").is_none()
                    && let Some(pid) = self.calls.values().find_map(|active| {
                        match (&active.method, &active.stage) {
                            (Method::Terminal(attachment), Stage::Subscribed(feed))
                                if input.writes_to(attachment) =>
                            {
                                feed.terminal_pid()
                            }
                            _ => None,
                        }
                    })
                {
                    payload["expectedPid"] = json!(pid);
                }
                let request = execute(
                    self.shared.clone(),
                    self.edits.clone(),
                    method.clone(),
                    payload,
                );
                self.queue(id, method, request);
                Ok(())
            }
        }
    }

    async fn image(&mut self, id: RequestId, data: &[u8]) -> Result<(), ()> {
        if !id.valid() || self.calls.contains_key(&id) {
            return Err(());
        }
        let method = Method::Upload;
        let permit = if !self.shared.access.operate {
            Err(Fault::Denied)
        } else if self.calls.len() >= MAX_ACTIVE {
            Err(Fault::Busy)
        } else {
            Uploading::acquire(self.shared.clone()).ok_or(Fault::Busy)
        };
        let permit = match permit {
            Err(fault) => {
                return self
                    .write(method.failure(&id, &self.shared.project, fault))
                    .await;
            }
            Ok(permit) => permit,
        };
        let request = uploads::parse(data);
        self.queue(id, method, async move {
            uploads::persist(&permit.0, request?)
                .await
                .map(Reply::Value)
        });
        Ok(())
    }

    fn queue(
        &mut self,
        id: RequestId,
        method: Method,
        request: impl Future<Output = Result<Reply, Fault>> + 'static,
    ) {
        let timeout = async {
            Timer::after(Duration::from_secs(50)).await;
            Err(Fault::Unknown)
        };
        let job = Box::pin(request.or(timeout));
        self.calls.insert(
            id,
            Active {
                method,
                stage: Stage::Pending(job),
            },
        );
    }

    async fn write(&mut self, frame: Value) -> Result<(), ()> {
        let text = transport::encode(&frame, transport::MAX_REPLY)?;
        drop(frame);
        self.send(Message::text(text)).await
    }

    async fn send(&mut self, message: Message) -> Result<(), ()> {
        async { self.socket.send(message).await.map_err(|_| ()) }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                Err(())
            })
            .await
    }
}
