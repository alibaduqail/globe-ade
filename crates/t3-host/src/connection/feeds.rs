//! Subscribe before taking each snapshot so that a concurrent change either
//! appears in the snapshot or causes an update. Every stream has one Ack slot.
use crate::{Fault, Shared, config::Providers, projection, terminal::metadata::Summaries, vcs};
use async_channel::{Receiver, Sender};
use async_io::Timer;
use futures_lite::{FutureExt, Stream, stream};
use globe_engine::{
    accounts::Provider,
    engine::{ListChange, Push, Space, ThreadHandle},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant},
};

type Changes<T> = Pin<Box<Receiver<T>>>;
type SnapshotUpdates = Pin<Box<dyn Stream<Item = Result<Value, Fault>>>>;
const CATALOG_REFRESH: Duration = Duration::from_secs(30);
const SHELL_BATCH: usize = 64;

struct Settings {
    groups: Changes<()>,
    agents: Option<Changes<()>>,
}

impl Settings {
    fn watch(shared: &Shared) -> Self {
        Self {
            groups: Box::pin(shared.engine.watch_thread_groups()),
            agents: shared
                .access
                .operate
                .then(|| Box::pin(shared.engine.watch_shared_agents())),
        }
    }
}

enum Feed {
    // The lease is already ready. No further lifecycle events precede close.
    Listening,
    Config {
        providers: Providers,
        refresh: Option<Timer>,
        settings: Settings,
    },
    Vcs {
        refresh: Sender<()>,
        changes: SnapshotUpdates,
    },
    HomeWidgets(SnapshotUpdates),
    Shell {
        changes: Changes<ListChange>,
        visible: HashSet<String>,
        settings: Settings,
        pending_rows: BTreeSet<String>,
    },
    Thread {
        handle: ThreadHandle,
        changes: Changes<Push>,
        bounded: bool,
        settings: Settings,
    },
    TerminalMetadata {
        changes: Changes<()>,
        listed: Summaries,
    },
    Terminal {
        thread: String,
        cwd: String,
        pid: Option<u32>,
        events: Changes<Value>,
    },
    Closed,
}

pub(super) struct Subscription {
    feed: Feed,
    sent: Option<Instant>,
}

pub(super) enum Progress {
    Config,
    Groups,
    Agents,
    NextBatch,
    Snapshot(Result<Value, Fault>),
    Shell(Option<ListChange>),
    Thread(bool),
    TerminalMetadata,
    Terminal(Option<Value>),
    Finished,
}

// A queued chunk can outlive its thread or checkout while waiting for an Ack.
fn terminal_visible(shared: &Shared, space: &Space, id: &str, cwd: &str) -> Result<(), Fault> {
    if !shared.access.terminal {
        return Err(Fault::Denied);
    }
    let handle = shared.engine.thread(id).ok_or(Fault::Missing)?;
    let visible = handle.read_open(|thread| {
        projection::visible(thread, space)
            && thread
                .workspace()
                .is_some_and(|w| w.path().to_str() == Some(cwd))
    });
    if visible != Some(true) {
        return Err(Fault::Missing);
    }
    Ok(())
}

fn visible_terminals(shared: &Shared, space: &Space) -> Summaries {
    let mut entries = shared.terminals.metadata.snapshot();
    entries.retain(|(thread, _), summary| {
        summary["cwd"]
            .as_str()
            .is_some_and(|cwd| terminal_visible(shared, space, thread, cwd).is_ok())
    });
    entries
}

impl Subscription {
    pub(super) fn terminal_metadata(
        shared: &Shared,
        space: &Space,
    ) -> Result<(Self, Value), Fault> {
        if !shared.access.terminal {
            return Err(Fault::Denied);
        }
        let changes = Box::pin(shared.terminals.metadata.watch());
        let listed = visible_terminals(shared, space);
        let snapshot = json!({"type":"snapshot","managerId":shared.environment,
            "terminals":listed.values().collect::<Vec<_>>()});
        let feed = Feed::TerminalMetadata { changes, listed };
        Ok((Self { feed, sent: None }, snapshot))
    }

    pub(super) fn finished() -> Self {
        Self {
            feed: Feed::Closed,
            sent: None,
        }
    }

    pub(super) fn listening() -> Self {
        Self {
            feed: Feed::Listening,
            sent: None,
        }
    }

    pub(super) fn config(shared: &Shared, space: &Space) -> (Self, Value) {
        let settings = Settings::watch(shared);
        let providers = shared.providers();
        let snapshot =
            json!({"version":1, "type":"snapshot","config":shared.config(space, &providers)});
        let feed = Feed::Config {
            providers,
            refresh: shared
                .access
                .operate
                .then(|| Timer::interval(CATALOG_REFRESH)),
            settings,
        };
        (Self { feed, sent: None }, snapshot)
    }

    pub(super) fn refresh_config(&mut self) {
        if let Feed::Config {
            refresh: Some(refresh),
            ..
        } = &mut self.feed
        {
            refresh.set_interval_at(Instant::now(), CATALOG_REFRESH);
        }
    }

    pub(super) fn vcs(
        shared: Arc<Shared>,
        method: vcs::Method,
        payload: Value,
        initial: Value,
    ) -> Self {
        let (refresh, requests) = async_channel::bounded(1);
        // The socket polls this stream only after an ACK. An interrupt drops
        // the in-flight read and its cancellation guard with the subscription.
        let changes = stream::unfold(initial, move |previous| {
            let shared = shared.clone();
            let payload = payload.clone();
            let requests = requests.clone();
            async move {
                loop {
                    async {
                        let _ = requests.recv().await;
                    }
                    .or(async {
                        Timer::after(Duration::from_secs(5)).await;
                    })
                    .await;
                    let result = vcs::query(&shared, method, payload.clone()).await;
                    match result {
                        Ok(value) if value == previous => continue,
                        Ok(value) => return Some((Ok(value.clone()), value)),
                        Err(Fault::Busy) => continue,
                        Err(error) => return Some((Err(error), previous)),
                    }
                }
            }
        });
        let feed = Feed::Vcs {
            refresh,
            changes: Box::pin(changes),
        };
        Self { feed, sent: None }
    }

    pub(super) fn refresh_vcs(&self) {
        if let Feed::Vcs { refresh, .. } = &self.feed {
            let _ = refresh.try_send(());
        }
    }

    pub(super) fn home_widgets(
        changes: impl Stream<Item = Result<Value, Fault>> + 'static,
    ) -> Self {
        Self {
            feed: Feed::HomeWidgets(Box::pin(changes)),
            sent: None,
        }
    }

    pub(super) fn terminal(
        shared: &Shared,
        thread: String,
        snapshot: &Value,
        events: Receiver<Value>,
    ) -> Result<Self, Fault> {
        let space = shared.space().ok_or(Fault::Denied)?;
        let cwd = snapshot["snapshot"]["cwd"]
            .as_str()
            .ok_or(Fault::Unavailable)?;
        terminal_visible(shared, &space, &thread, cwd)?;
        let feed = Feed::Terminal {
            thread,
            cwd: cwd.to_owned(),
            pid: snapshot["snapshot"]["pid"]
                .as_u64()
                .and_then(|pid| pid.try_into().ok()),
            events: Box::pin(events),
        };
        Ok(Self { feed, sent: None })
    }

    pub(super) fn terminal_pid(&self) -> Option<u32> {
        match &self.feed {
            Feed::Terminal { pid, events, .. } if !events.is_closed() => *pid,
            _ => None,
        }
    }

    pub(super) async fn shell(shared: &Shared, space: &Space) -> Result<(Self, Value), Fault> {
        let settings = Settings::watch(shared);
        let watch = shared.engine.watch_threads();
        let mut visible = HashSet::new();
        let mut threads = Vec::new();
        for row in watch.threads {
            if row.space == shared.project
                && let Some(handle) = shared.engine.thread(&row.id)
                && let Some(value) = projection::shell_for(&handle, space, Some(shared))
            {
                visible.insert(row.id);
                threads.push(value);
            }
        }
        let snapshot = projection::shell_snapshot(shared, space, threads).await?;
        let feed = Feed::Shell {
            changes: Box::pin(watch.changes),
            visible,
            settings,
            pending_rows: BTreeSet::new(),
        };
        let mut event = json!({"kind":"snapshot"});
        event["snapshot"] = snapshot;
        Ok((Self { feed, sent: None }, event))
    }

    pub(super) async fn detail(
        shared: &Shared,
        id: &str,
        bounded: bool,
    ) -> Result<(Self, Value), Fault> {
        let (space, handle) = projection::open(shared, id).await?;
        let settings = Settings::watch(shared);
        let changes = Box::pin(handle.watch(None).ok_or(Fault::Missing)?.pushes);
        let mut snapshot = projection::snapshot(shared, &handle, &space, bounded)?;
        snapshot["kind"] = json!("snapshot");
        let feed = Feed::Thread {
            handle,
            changes,
            bounded,
            settings,
        };
        Ok((Self { feed, sent: None }, snapshot))
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Progress> {
        if self.sent.is_some() {
            return Poll::Pending;
        }
        if let Feed::Config { settings, .. }
        | Feed::Shell { settings, .. }
        | Feed::Thread { settings, .. } = &mut self.feed
        {
            if let Poll::Ready(event) = settings.groups.as_mut().poll_next(cx) {
                return Poll::Ready(event.map_or(Progress::Finished, |()| Progress::Groups));
            }
            if let Some(agents) = &mut settings.agents
                && let Poll::Ready(event) = agents.as_mut().poll_next(cx)
            {
                return Poll::Ready(event.map_or(Progress::Finished, |()| Progress::Agents));
            }
        }
        match &mut self.feed {
            Feed::Listening | Feed::Config { refresh: None, .. } => Poll::Pending,
            Feed::Config {
                refresh: Some(refresh),
                ..
            } => Pin::new(refresh).poll_next(cx).map(|_| Progress::Config),
            Feed::Vcs { changes, .. } | Feed::HomeWidgets(changes) => changes
                .as_mut()
                .poll_next(cx)
                .map(|update| update.map_or(Progress::Finished, Progress::Snapshot)),
            Feed::Shell { pending_rows, .. } if !pending_rows.is_empty() => {
                Poll::Ready(Progress::NextBatch)
            }
            Feed::Shell { changes, .. } => changes.as_mut().poll_next(cx).map(Progress::Shell),
            Feed::Thread { changes, .. } => changes
                .as_mut()
                .poll_next(cx)
                .map(|push| Progress::Thread(push.is_some())),
            Feed::TerminalMetadata { changes, .. } => changes
                .as_mut()
                .poll_next(cx)
                .map(|event| event.map_or(Progress::Finished, |()| Progress::TerminalMetadata)),
            Feed::Terminal { events, .. } => events.as_mut().poll_next(cx).map(Progress::Terminal),
            Feed::Closed => Poll::Ready(Progress::Finished),
        }
    }

    pub(super) fn sent(&mut self) {
        self.sent = Some(Instant::now());
    }
    pub(super) fn ack(&mut self) {
        self.sent = None;
    }
    pub(super) fn overdue(&self) -> bool {
        self.sent.is_some_and(|at| at.elapsed().as_secs() >= 60)
    }

    pub(super) async fn changed(
        &mut self,
        shared: &Shared,
        progress: Progress,
    ) -> Result<Vec<Value>, Fault> {
        let space = shared.space().ok_or(Fault::Denied)?;
        let mut updates = Vec::new();
        match (&mut self.feed, progress) {
            (Feed::Vcs { .. } | Feed::HomeWidgets(_), Progress::Snapshot(result)) => {
                updates.push(result?)
            }
            (Feed::Config { .. }, Progress::Groups) => {
                updates.push(json!({"version":1,"type":"settingsUpdated",
                    "payload":{"settings":shared.settings()}}));
            }
            (Feed::Config { providers, .. }, Progress::Config | Progress::Agents) => {
                let next = shared.providers();
                if *providers != next {
                    updates.push(json!({"version":1,"type":"providerStatuses",
                        "payload":{"providers":next.checked()}}));
                    *providers = next;
                }
            }
            (Feed::TerminalMetadata { listed, .. }, Progress::TerminalMetadata) => {
                let next = visible_terminals(shared, &space);
                for (thread, id) in listed.keys().filter(|key| !next.contains_key(*key)) {
                    updates.push(json!({"type":"remove","threadId":thread,"terminalId":id}));
                }
                for (key, summary) in &next {
                    if listed.get(key) != Some(summary) {
                        updates.push(json!({"type":"upsert","terminal":summary}));
                    }
                }
                *listed = next;
            }
            (
                Feed::Terminal {
                    thread, cwd, pid, ..
                },
                Progress::Terminal(Some(event)),
            ) => {
                terminal_visible(shared, &space, thread, cwd)?;
                if event["type"] == "exited" {
                    *pid = None;
                }
                if event["type"] == "closed" {
                    self.feed = Feed::Closed;
                }
                updates.push(event);
            }
            (Feed::Thread { handle, .. }, Progress::Groups)
                if !handle.read(|thread| thread.record().group.is_some()) => {}
            (Feed::Thread { handle, .. }, Progress::Agents)
                if !handle.read(|thread| thread.active_provider() == Provider::Acp) => {}
            (
                Feed::Thread {
                    handle,
                    changes,
                    bounded,
                    ..
                },
                Progress::Thread(true) | Progress::Groups | Progress::Agents,
            ) => {
                // Changes may be split at arbitrary token boundaries. Flatten
                // any already queued pushes into one current, consistent view.
                for _ in 0..255 {
                    if changes.try_recv().is_err() {
                        break;
                    }
                }
                let mut snapshot = projection::snapshot(shared, handle, &space, *bounded)?;
                snapshot["kind"] = json!("snapshot");
                updates.push(snapshot);
            }
            (
                Feed::Shell {
                    changes,
                    visible,
                    pending_rows,
                    ..
                },
                event,
            ) => {
                let mut refresh_space = false;
                let first = match event {
                    Progress::Shell(Some(change)) => Some(change),
                    Progress::Groups | Progress::Agents => {
                        let agents = matches!(event, Progress::Agents);
                        refresh_space = agents && space.model.provider == Provider::Acp;
                        for id in visible.iter() {
                            if shared.engine.thread(id).is_some_and(|handle| {
                                handle.read(|thread| {
                                    if agents {
                                        thread.active_provider() == Provider::Acp
                                    } else {
                                        thread.record().group.is_some()
                                    }
                                })
                            }) {
                                pending_rows.insert(id.clone());
                            }
                        }
                        None
                    }
                    Progress::NextBatch => None,
                    _ => return Err(Fault::Unavailable),
                };
                let mut dirty = HashSet::new();
                let ready = first
                    .into_iter()
                    .chain(std::iter::from_fn(|| changes.try_recv().ok()).take(SHELL_BATCH - 1));
                for change in ready {
                    match change {
                        ListChange::Space(s) if s.id() == shared.project => refresh_space = true,
                        ListChange::SpaceRemoved(id) if id == shared.project => {
                            return Err(Fault::Denied);
                        }
                        ListChange::Thread(t) if t.space == shared.project => {
                            dirty.insert(t.id);
                        }
                        ListChange::ThreadRemoved(id) if visible.contains(&id) => {
                            dirty.insert(id);
                        }
                        _ => {}
                    }
                }
                if refresh_space {
                    let project = projection::project_for(&space, shared).await?;
                    updates.push(json!({"kind":"project.updated","sequence":shared.next(),"project":project}));
                }
                let remaining = SHELL_BATCH - dirty.len();
                dirty.extend(std::iter::from_fn(|| pending_rows.pop_first()).take(remaining));
                for id in dirty {
                    let row = shared
                        .engine
                        .thread(&id)
                        .and_then(|h| projection::shell_for(&h, &space, Some(shared)));
                    if let Some(thread) = row {
                        visible.insert(id);
                        updates.push(json!({"kind":"thread.updated","sequence":shared.next(),"location":"active","thread":thread}));
                    } else if visible.remove(&id) {
                        updates.push(json!({"kind":"thread.removed","sequence":shared.next(),"location":"active","threadId":id}));
                    }
                }
            }
            _ => return Err(Fault::Unavailable),
        }
        Ok(updates)
    }
}

#[cfg(test)]
mod tests {
    use super::{Fault, Progress, Shared, Space, Subscription, ThreadHandle};
    use crate::Access;
    use async_channel::Sender;
    use globe_engine::{
        engine::Engine,
        history::{Record, Visibility},
    };
    use serde_json::{Value, json};
    use std::task::{Context, Poll, Waker};

    fn attached() -> (Shared, ThreadHandle, Sender<Value>, Subscription) {
        let space = Space {
            root: "/workspace/project".into(),
            name: "Project".into(),
            model: Default::default(),
            symbol: String::new(),
            colors: (0, 0),
            instructions: None,
        };
        let engine = Engine::new(None);
        engine.set_spaces(vec![space.clone()]);
        let mut record = Record::new(space.root.clone());
        record
            .session
            .import_exchange("Sent".into(), "Reply".into());
        let handle = engine.adopt(record, space.model.clone());
        let shared = Shared::new(
            engine,
            space.id(),
            Access {
                terminal: true,
                ..Default::default()
            },
            0,
        );
        let (sender, events) = async_channel::bounded(2);
        let snapshot = json!({"type":"snapshot","snapshot":{"cwd":space.root}});
        let subscription =
            Subscription::terminal(&shared, handle.id().to_owned(), &snapshot, events).unwrap();
        (shared, handle, sender, subscription)
    }

    #[test]
    fn changing_group_visibility_updates_open_read_only_subscriptions() {
        use async_io::block_on;
        let (shared, handle, _, _) = attached();
        let space = shared.space().unwrap();
        let group = json!({"id":"design","name":"Design"});
        handle.desk_with(|thread| {
            thread.record_mut().group = Some(serde_json::from_value(group.clone()).unwrap());
        });
        let (mut config, initial) = Subscription::config(&shared, &space);
        assert_eq!(initial["config"]["settings"]["threadGroupsEnabled"], false);
        let (mut shell, initial) = block_on(Subscription::shell(&shared, &space)).unwrap();
        assert!(initial["snapshot"]["threads"][0]["group"].is_null());
        let (mut detail, initial) =
            block_on(Subscription::detail(&shared, handle.id(), true)).unwrap();
        assert!(initial["projection"]["thread"]["group"].is_null());

        let update = |subscription: &mut Subscription| {
            let mut cx = Context::from_waker(Waker::noop());
            assert!(subscription.poll(&mut cx).is_pending());
            subscription.ack();
            let Poll::Ready(progress) = subscription.poll(&mut cx) else {
                panic!("missing preference update");
            };
            let mut events = block_on(subscription.changed(&shared, progress)).unwrap();
            assert_eq!(events.len(), 1);
            events.pop().unwrap()
        };
        for enabled in [true, false, true] {
            config.sent();
            shell.sent();
            detail.sent();
            shared.engine.set_thread_groups_enabled(enabled);
            let settings = update(&mut config);
            assert_eq!(settings["type"], "settingsUpdated");
            assert_eq!(
                settings["payload"]["settings"]["threadGroupsEnabled"],
                enabled
            );
            let expected = if enabled { &group } else { &Value::Null };
            assert_eq!(&update(&mut shell)["thread"]["group"], expected);
            assert_eq!(
                &update(&mut detail)["projection"]["thread"]["group"],
                expected
            );
        }
    }

    #[test]
    fn sharing_changes_refresh_idle_acp_threads_and_the_provider_list() {
        use async_io::block_on;
        use globe_engine::models::LocalAgent;

        let (mut shared, handle, _, _) = attached();
        shared.access.operate = true;
        let space = shared.space().unwrap();
        let mut agent =
            LocalAgent::new("Local".into(), "/fixture/agent".into(), vec![], vec![]).unwrap();
        agent.set_shared(true);
        let model = agent.shared_model("default").unwrap();
        let instance = crate::ids::agent_instance(&shared.environment, &agent.id());
        handle.desk_with(|thread| thread.record_mut().model = Some(model));
        let mut catalog = shared.engine.models();
        let (mut config, _) = Subscription::config(&shared, &space);
        let (mut shell, _) = block_on(Subscription::shell(&shared, &space)).unwrap();
        let (mut detail, _) = block_on(Subscription::detail(&shared, handle.id(), true)).unwrap();

        let update = |feed: &mut Subscription| {
            let mut cx = Context::from_waker(Waker::noop());
            feed.ack();
            let Poll::Ready(progress) = feed.poll(&mut cx) else {
                panic!("missing sharing update");
            };
            let events = block_on(feed.changed(&shared, progress)).unwrap();
            assert_eq!(events.len(), 1);
            events.into_iter().next().unwrap()
        };
        for enabled in [true, false, true] {
            agent.set_shared(enabled);
            catalog.set_local_agents(vec![agent.clone()]);
            shared.engine.set_models(catalog.clone());
            let expected = if enabled {
                instance.as_str()
            } else {
                "orbitExternal"
            };
            let providers = update(&mut config);
            assert_eq!(
                providers["payload"]["providers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["instanceId"] == instance),
                enabled
            );
            assert_eq!(update(&mut shell)["thread"]["providerInstanceId"], expected);
            assert_eq!(
                update(&mut detail)["projection"]["thread"]["providerInstanceId"],
                expected
            );
        }
    }

    #[test]
    fn group_refresh_waits_for_ack_between_shell_batches() {
        use async_io::block_on;
        let (shared, _, _, _) = attached();
        let space = shared.space().unwrap();
        for _ in 0..65 {
            let mut record = Record::new(space.root.clone());
            record.session.import_exchange("Q".into(), "A".into());
            record.group = Some(serde_json::from_value(json!({"id":"qa","name":"QA"})).unwrap());
            shared.engine.adopt(record, space.model.clone());
        }
        let (mut shell, _) = block_on(Subscription::shell(&shared, &space)).unwrap();
        shared.engine.set_thread_groups_enabled(true);
        let mut cx = Context::from_waker(Waker::noop());
        let mut ids = std::collections::HashSet::new();
        for _ in 0..2 {
            let Poll::Ready(progress) = shell.poll(&mut cx) else {
                panic!("missing group rows");
            };
            let updates = block_on(shell.changed(&shared, progress)).unwrap();
            assert!(updates.len() <= 64);
            for event in updates {
                assert_eq!(event["thread"]["group"]["id"], "qa");
                ids.insert(event["thread"]["id"].as_str().unwrap().to_owned());
            }
            shell.sent();
            assert!(shell.poll(&mut cx).is_pending());
            shell.ack();
        }
        assert_eq!(ids.len(), 65);
        assert!(shell.poll(&mut cx).is_pending());
    }

    #[test]
    fn output_queued_behind_an_ack_is_withheld_after_archive() {
        let (shared, handle, sender, mut subscription) = attached();
        let mut cx = Context::from_waker(Waker::noop());
        subscription.sent();
        sender
            .try_send(json!({"type":"output","data":"private"}))
            .unwrap();
        assert!(subscription.poll(&mut cx).is_pending());
        handle.desk_with(|thread| thread.record_mut().visibility = Visibility::Archived);
        subscription.ack();
        let Poll::Ready(progress) = subscription.poll(&mut cx) else {
            panic!("no queued output");
        };
        assert_eq!(
            async_io::block_on(subscription.changed(&shared, progress)),
            Err(Fault::Missing)
        );
        drop(subscription);
        assert!(sender.is_closed());
    }

    #[test]
    fn exit_keeps_the_watch_until_close_has_been_acknowledged() {
        let (shared, _handle, sender, mut subscription) = attached();
        let mut cx = Context::from_waker(Waker::noop());
        for kind in ["exited", "closed"] {
            let event = json!({"type":kind});
            sender.try_send(event.clone()).unwrap();
            let Poll::Ready(progress) = subscription.poll(&mut cx) else {
                panic!("missing {kind}");
            };
            assert_eq!(
                async_io::block_on(subscription.changed(&shared, progress)).unwrap(),
                vec![event]
            );
            subscription.sent();
            assert!(subscription.poll(&mut cx).is_pending());
            subscription.ack();
        }
        assert!(matches!(
            subscription.poll(&mut cx),
            Poll::Ready(Progress::Finished)
        ));
    }
}
