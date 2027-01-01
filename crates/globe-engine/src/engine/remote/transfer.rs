//! An outside grant can copy only its own completed project-folder conversations.
mod merge;

use super::{Engine, Feed, Inner, Record, Rejection, SupervisedId, ThreadHandle, copy, lock};
use crate::{
    engine::Space,
    history::{ContextTransfer, Delivered, History, Parent, TransferState, WorkspaceChoice},
    thread::{State, Thread},
};
use globe_core::{portable::shareable_text, readable::visible};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::MutexGuard;
use uuid::Uuid;

const PREFIX: &str = "orbit.transfer.outside.v1:";
const INVALID: Rejection =
    Rejection::Invalid("Choose a conversation and a valid fork or status request.");
const UNSTABLE: Rejection = Rejection::Invalid("Choose a completed reply with shareable text.");

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Request {
    Fork(Fork),
    Status { thread_id: String },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Fork {
    thread_id: String,
    client_request_id: String,
    title: Option<String>,
    source_point: Option<Point>,
}

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Point {
    LatestStable {},
    Run { run_id: String },
}

struct Grant<'a> {
    engine: &'a Engine,
    space: &'a Space,
    project: String,
    owner: &'a str,
    live: &'a dyn Fn() -> bool,
}

impl Engine {
    /// Run on the gateway's blocking worker. Only the host supplies the owner,
    /// project and live grant check, including for retries.
    pub fn transfer_supervised(
        &self,
        space: &Space,
        owner: &str,
        args: Value,
        live: impl Fn() -> bool,
    ) -> Result<Value, Rejection> {
        let grant = Grant::new(self, space, owner, &live)?;
        if args.get("title").is_some_and(Value::is_null)
            || args.get("sourcePoint").is_some_and(Value::is_null)
        {
            return Err(INVALID);
        }
        let request = serde_json::from_value(args).map_err(|_| INVALID)?;
        let reply = match request {
            Request::Fork(request) => grant.fork(request)?,
            Request::Status { thread_id } => grant.status(&thread_id)?,
        };
        grant.check()?;
        Ok(reply)
    }
}

impl Record {
    pub(in crate::engine) fn outside_fork(&self) -> Option<(&ContextTransfer, SupervisedId)> {
        let parent = self.parent()?;
        let last = parent.turn.checked_sub(1)?;
        self.transfers.iter().find_map(|(key, transfer)| {
            if transfer.source != parent.thread
                || last > transfer.turn
                || !matches!(transfer.state, TransferState::Fork { native: false })
                || transfer.checkout.is_some()
            {
                return None;
            }
            let id = SupervisedId::from_delivery(key)?;
            (id.launch
                && id.command.starts_with(PREFIX)
                && id
                    .launched_by
                    .as_deref()
                    .is_some_and(|owner| owner.starts_with("mcp:")))
            .then_some((transfer, id))
        })
    }
}

fn selected_turn(thread: &Thread, point: Option<&Point>) -> Result<usize, Rejection> {
    let record = thread.record();
    let turn = match point {
        None | Some(Point::LatestStable {}) => thread.last_completed_reply(),
        Some(Point::Run { run_id }) => record.turn_for_run(run_id),
    }
    .ok_or(UNSTABLE)?;
    if !thread.can_transfer_after(turn)
        || record
            .sources
            .get(&turn)
            .is_none_or(|source| source.external_author.is_some())
    {
        return Err(UNSTABLE);
    }
    Ok(turn)
}

impl Fork {
    fn identity(&self, grant: &Grant<'_>) -> Result<(String, String), Rejection> {
        if self.title.as_ref().is_some_and(|s| {
            !shareable_text(s)
                || s.chars().count() > 120
                || s.chars().any(char::is_control)
                || visible(s) != s.as_str()
        }) {
            return Err(INVALID);
        }
        grant.identity(PREFIX, &self.client_request_id, self)
    }
}

impl<'a> Grant<'a> {
    fn new(
        engine: &'a Engine,
        space: &'a Space,
        owner: &'a str,
        live: &'a dyn Fn() -> bool,
    ) -> Result<Self, Rejection> {
        if owner.strip_prefix("mcp:").is_none_or(str::is_empty) {
            return Err(Rejection::NotFound);
        }
        let grant = Self {
            engine,
            space,
            project: space.id(),
            owner,
            live,
        };
        grant.check()?;
        Ok(grant)
    }

    fn identity(
        &self,
        prefix: &str,
        request: &str,
        body: &impl Serialize,
    ) -> Result<(String, String), Rejection> {
        if request.is_empty()
            || request.len() > 256
            || request.trim() != request
            || request.chars().any(char::is_control)
        {
            return Err(Rejection::Invalid("Choose a valid client request ID."));
        }
        // The ID is stable even after deletion. A changed body collides with
        // the original claim instead of naming a second target.
        let scope = format!("{prefix}{}:{}", self.project, self.owner);
        let namespace = Uuid::new_v5(&Uuid::NAMESPACE_URL, scope.as_bytes());
        let target = Uuid::new_v5(&namespace, request.as_bytes()).to_string();
        let key = SupervisedId {
            project: self.project.clone(),
            command: format!("{prefix}{target}"),
            message: None,
            fingerprint: Sha256::digest(serde_json::to_vec(body).map_err(|_| INVALID)?).into(),
            launch: prefix == PREFIX,
            launched_by: Some(self.owner.into()),
            images: Vec::new(),
        }
        .encode()?;
        Ok((target, key))
    }
}

impl Grant<'_> {
    fn check(&self) -> Result<(), Rejection> {
        let root = &self.space.root;
        if !(self.live)()
            || !self.engine.can_operate_project(&self.project)
            || !self.engine.spaces().contains(self.space)
            || !root.is_dir()
            || root.canonicalize().as_ref().ok() != Some(root)
        {
            return Err(Rejection::NotFound);
        }
        Ok(())
    }

    fn owns(&self, thread: &Thread) -> bool {
        let record = thread.record();
        if !thread.visible_in(self.space)
            || !thread.shares_history()
            || thread.workspace_choice() != WorkspaceChoice::Project
            || record.worktree().is_some()
            || record.worktree_base().is_some()
            || record.repository_fork().is_some()
            || record.handoff_root.is_some()
            || record.supervised_draft_base.is_some()
            || record.side_context().is_some()
            || record.delegation().is_some()
            || record.side_chat_parent().is_some()
        {
            return false;
        }
        let launch = if record.parent().is_some() {
            record.outside_fork().map(|(_, id)| id)
        } else {
            record.deliveries.first().and_then(|delivery| {
                let id = SupervisedId::from_delivery(&delivery.id)?;
                (!delivery.cancelled
                    && delivery.followup.is_none()
                    && matches!(
                        (delivery.asked, delivery.turn, &id.message),
                        (Delivered::Prompt, Some(0), Some(_)) | (Delivered::Thread, None, None)
                    ))
                .then_some(id)
            })
        };
        launch.is_some_and(|id| {
            id.launch && id.project == self.project && id.launched_by.as_deref() == Some(self.owner)
        })
    }

    fn checked<'a>(&self, handle: &'a ThreadHandle) -> Result<MutexGuard<'a, Inner>, Rejection> {
        let guard = self.inspect(handle)?;
        Self::no_pending_transfer(&guard)?;
        Ok(guard)
    }

    fn no_pending_transfer(guard: &Inner) -> Result<(), Rejection> {
        if guard
            .thread
            .record()
            .transfers
            .values()
            .any(|t| matches!(t.state, TransferState::Pending { .. }))
        {
            return Err(Rejection::NotFound);
        }
        Ok(())
    }

    fn inspect<'a>(&self, handle: &'a ThreadHandle) -> Result<MutexGuard<'a, Inner>, Rejection> {
        if !handle.opened_here() {
            // Archive outlines already carry ownership. Don't open arbitrary history.
            if handle.read_open(|t| self.owns(t)) != Some(true) {
                return Err(Rejection::NotFound);
            }
            let _ = handle.opened().recv_blocking();
        }
        let guard = handle.lock();
        self.validate(handle, &guard)?;
        Ok(guard)
    }

    fn validate(&self, handle: &ThreadHandle, guard: &Inner) -> Result<(), Rejection> {
        let thread = &guard.thread;
        let record = thread.record();
        if guard.closed
            || record.id != handle.id()
            || !self.owns(thread)
            || !handle.in_project(&lock(&self.engine.0.lists), self.space)
            || !thread.permits_outside_write(&self.engine.catalog())
            || thread.choice().validate().is_err()
            || thread.session_lost()
            || thread.at_work()
            || thread.has_unsettled_work()
            || thread.watching()
            || record.has_draft()
            || record.goes_on_ms.is_some()
            || !matches!(
                thread.state(),
                State::Done | State::Stopped | State::Failed | State::CutOff
            )
            || record.transfers.iter().any(|(key, t)| {
                matches!(t.state, TransferState::Pending { .. }) && self.merge_id(key).is_none()
            })
        {
            return Err(Rejection::NotFound);
        }
        Ok(())
    }

    fn fork(&self, request: Fork) -> Result<Value, Rejection> {
        let engine = self.engine;
        let source = engine
            .thread(&request.thread_id)
            .ok_or(Rejection::NotFound)?;
        if self.checked(&source)?.thread.record().parent().is_some() {
            return Err(Rejection::NotFound);
        }
        let (id, key) = request.identity(self)?;
        let pending = engine.control_once(&key, true, || {
            let guard = self.checked(&source)?;
            let thread = &guard.thread;
            let through = selected_turn(thread, request.source_point.as_ref())?;
            let source_run = thread.record().run_id(through);
            let model = thread.choice().clone();
            let history_off = thread.record().history_off;
            let copy = thread.repository_copy(through).map_err(|_| UNSTABLE)?;
            drop(guard);

            let title = request
                .title
                .as_deref()
                .unwrap_or("Forked conversation")
                .trim()
                .to_owned();
            let mut record = copy::portable_record(self.space, &model, copy.clone(), title);
            // Like a local fork, this continuation inherits the source's choice.
            // A separate imported conversation keeps the private default.
            record.history_off = history_off;
            record.id.clone_from(&id);
            record.parent = Some(Parent {
                thread: request.thread_id.clone(),
                turn: record.turn_count(),
                first: request.thread_id.clone(),
                delegation: None,
                side_chat: None,
                side_context: None,
            });
            record.transfers.insert(
                key.clone(),
                ContextTransfer {
                    source: request.thread_id.clone(),
                    source_run: source_run.clone(),
                    turn: through,
                    sequence: record.session.event_count(),
                    checkout: None,
                    state: TransferState::Fork { native: false },
                },
            );
            let root = engine
                .0
                .archive
                .as_ref()
                .and_then(|a| a.writable_root())
                .ok_or(Rejection::CouldNotSave)?;
            let _reservation = engine.reserve_draft(&record, false)?;
            let stage = tempfile::tempdir_in(root).map_err(|_| Rejection::CouldNotSave)?;
            History::new(stage.path().to_owned())
                .save(&record)
                .map_err(|_| Rejection::CouldNotSave)?;

            let joining = engine.0.profile_saves.joining();
            self.check()?;
            let guard = self.checked(&source)?;
            let thread = &guard.thread;
            if thread.choice() != &model
                || selected_turn(thread, request.source_point.as_ref())? != through
                || thread.record().run_id(through) != source_run
                || thread.repository_copy(through).as_ref() != Ok(&copy)
                || !(self.live)()
            {
                return Err(Rejection::SettingsChanged);
            }
            History::new(root.to_owned())
                .publish_fork(&record, stage.path())
                .map_err(|_| Rejection::CouldNotSave)?;
            drop(guard);
            let reply = record.transfers[&key].reply(&id);
            let handle = engine.adopt_joined(record, self.space.model.clone(), joining);
            engine.tell_desk(Feed::Created(handle));
            Ok(reply)
        });
        pending
            .recv_blocking()
            .map_err(|_| Rejection::OutcomeUnknown)??;
        let target = engine.thread(&id).ok_or(Rejection::NotFound)?;
        if !self
            .checked(&target)?
            .thread
            .record()
            .transfers
            .contains_key(&key)
        {
            return Err(Rejection::NotFound);
        }
        drop(self.checked(&source)?);
        engine.control_result(&key).ok_or(Rejection::OutcomeUnknown)
    }

    fn status(&self, id: &str) -> Result<Value, Rejection> {
        let selected = self.engine.thread(id).ok_or(Rejection::NotFound)?;
        let parent = self
            .inspect(&selected)?
            .thread
            .record()
            .parent()
            .map(|p| p.thread.clone());
        let (source, targets) = if let Some(parent) = parent {
            let source = self.engine.thread(&parent).ok_or(Rejection::NotFound)?;
            (source, vec![selected])
        } else {
            (selected, self.engine.project_threads(self.space))
        };
        let mut rows = Vec::new();
        let mut forks = std::collections::HashSet::new();
        for target in targets {
            if !(self.live)() {
                return Err(Rejection::NotFound);
            }
            if target.read_open(|thread| {
                thread
                    .record()
                    .parent()
                    .is_some_and(|p| p.thread == source.id())
            }) != Some(true)
            {
                continue;
            }
            let Ok(guard) = self.checked(&target) else {
                continue;
            };
            let Some((transfer, receipt)) = guard.thread.record().outside_fork() else {
                continue;
            };
            if transfer.source == source.id() {
                forks.insert(target.id().to_owned());
                rows.push(json!({
                    "id":receipt.command,
                    "sourceThreadId":transfer.source,
                    "targetThreadId":target.id(),
                    "status":"resolved_portable",
                    "sourcePoint":{"type":"run","runId":transfer.source_run}
                }));
            }
        }
        let guard = self.inspect(&source)?;
        for (key, transfer) in &guard.thread.record().transfers {
            if forks.contains(&transfer.source)
                && let Some(id) = self.merge_id(key)
            {
                let status = match transfer.state {
                    TransferState::Pending { .. } => "pending",
                    TransferState::Consumed => "consumed",
                    TransferState::Superseded => "superseded",
                    TransferState::Failed => "failed",
                    _ => continue,
                };
                rows.push(json!({"id":id,"sourceThreadId":transfer.source,
                    "targetThreadId":source.id(),"status":status,
                    "sourcePoint":{"type":"run","runId":transfer.source_run}}));
            }
        }
        drop(guard);
        rows.sort_unstable_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        Ok(json!({"transfers":rows}))
    }
}

#[cfg(test)]
mod tests {
    mod merge;
    use super::*;
    use crate::{
        archive::Worker,
        history::{Delivery, Source},
        thread::Action,
    };
    use globe_core::runtime::Permissions;
    use std::path::Path;

    const OWNER: &str = "mcp:original";

    fn space(root: &Path) -> Space {
        Space {
            root: root.canonicalize().unwrap(),
            name: "Project".into(),
            symbol: "P".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        }
    }

    fn launched(space: &Space) -> Record {
        let mut record = Record::new_in_workspace(space.root.clone(), WorkspaceChoice::Project);
        record.history_off = false;
        let launch = SupervisedId {
            project: space.id(),
            command: format!("launch-{}", record.id),
            message: None,
            fingerprint: [0; 32],
            launch: true,
            launched_by: Some(OWNER.into()),
            images: Vec::new(),
        };
        record.deliveries.push(Delivery {
            id: launch.encode().unwrap(),
            turn: None,
            followup: None,
            cancelled: false,
            asked: Delivered::Thread,
        });
        for (i, text) in ["First", "Next"].into_iter().enumerate() {
            record.session.import_exchange(text.into(), "Answer".into());
            record.sources.insert(i, Source::default());
        }
        record
    }

    #[test]
    fn outside_transfer_reopens_the_exact_receipt_and_checks_both_ends() {
        let project = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let space = space(project.path());
        let source = launched(&space);
        let run = source.run_id(0);
        let fork = json!({"action":"fork","threadId":source.id, "title":"Review",
            "sourcePoint":{"type":"run","runId":run}, "clientRequestId":"once"});
        let status = |id: &str| json!({"action":"status","threadId":id});
        History::new(data.path().to_owned()).save(&source).unwrap();
        let open = || {
            let engine = Engine::new(Some(Worker::start(data.path().to_owned())));
            engine.set_spaces(vec![space.clone()]);
            engine.load(&space.root, space.model.clone()).unwrap();
            engine
        };
        let engine = open();
        let receipt = engine
            .transfer_supervised(&space, OWNER, fork.clone(), || true)
            .unwrap();
        let id = receipt["targetThreadId"].as_str().unwrap();
        let child = engine.thread(id).unwrap();
        assert_ne!(id, source.id);
        assert_eq!(child.record().turn_count(), 1);
        assert_eq!(child.record().title, "Review");
        let expected = engine
            .transfer_supervised(&space, OWNER, status(&source.id), || true)
            .unwrap();
        let rows = expected["transfers"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["sourceThreadId"], source.id);
        assert_eq!(rows[0]["targetThreadId"], id);
        assert_eq!(rows[0]["sourcePoint"], json!({"type":"run","runId":run}));
        assert_eq!(rows[0]["status"], "resolved_portable");
        assert!(!expected.to_string().contains(OWNER));
        engine.shutdown();

        let engine = open();
        let call = |args| engine.transfer_supervised(&space, OWNER, args, || true);
        assert_eq!(call(status(id)), Ok(expected));
        assert_eq!(call(fork.clone()), Ok(receipt.clone()));
        for (field, value) in [
            ("title", json!("Other")),
            ("sourcePoint", json!({"type":"latest_stable"})),
        ] {
            let mut changed = fork.clone();
            changed[field] = value;
            assert_eq!(call(changed), Err(Rejection::SettingsChanged));
        }
        for args in [status(id), status(&source.id), fork.clone()] {
            assert_eq!(
                engine.transfer_supervised(&space, "mcp:other", args, || true),
                Err(Rejection::NotFound)
            );
        }
        let child = engine.thread(id).unwrap();
        child.desk(Action::KeepDraft("private".into())).unwrap();
        assert_eq!(call(status(&source.id)).unwrap(), json!({"transfers":[]}));
        assert!(call(status(id)).is_err());
        assert!(call(fork.clone()).is_err());
        child.desk(Action::KeepDraft("".into())).unwrap();
        assert_eq!(call(fork.clone()), Ok(receipt.clone()));
        engine
            .thread(&source.id)
            .unwrap()
            .desk(Action::SetHistory {
                index: 1,
                enabled: false,
            })
            .unwrap();
        assert!(call(status(id)).is_err());
        assert!(call(fork).is_err());
        assert_eq!(engine.project_threads(&space).len(), 2);
        engine.shutdown();
    }

    #[test]
    fn outside_transfer_refuses_foreign_dirty_and_unstable_sources_before_publication() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let here = space(dir.path());
        let away = space(other.path());
        let profile = dir.path().join("profile");
        let engine = Engine::new(Some(Worker::start(profile.clone())));
        engine.set_spaces(vec![here.clone(), away.clone()]);
        engine.loaded(&here.root);
        engine.loaded(&away.root);
        let fork = |id: &str| json!({"action":"fork","threadId":id,"clientRequestId":id});
        let call = |args| engine.transfer_supervised(&here, OWNER, args, || true);
        let mut local = launched(&here);
        local.deliveries.clear();
        let mut private = launched(&here);
        private.history_off = true;
        let mut worktree = launched(&here);
        worktree.workspace_choice = WorkspaceChoice::NewWorktree;
        let mut elevated = launched(&here);
        elevated.permissions = Permissions::Bypass;
        let mut queued = launched(&here);
        queued.queue = serde_json::from_value(json!([{
            "text":"Waiting","model":here.model,"permissions":Permissions::Manual
        }]))
        .unwrap();
        let mut busy = launched(&here);
        busy.session.apply(globe_core::session::Event::Sent(
            globe_core::session::Command::Prompt("Running".into()),
        ));
        for record in [
            local,
            private,
            worktree,
            elevated,
            queued,
            busy,
            launched(&away),
        ] {
            let handle = engine.adopt(record, here.model.clone());
            assert_eq!(call(fork(handle.id())), Err(Rejection::NotFound));
            assert_eq!(
                call(json!({"action":"status","threadId":handle.id()})),
                Err(Rejection::NotFound)
            );
        }
        let mut source = launched(&here);
        let old = source.run_id(1);
        source.session = source.session.rewound_before(1);
        source
            .session
            .import_exchange("Replaced".into(), "secret token".into());
        let handle = engine.adopt(source, here.model.clone());
        let mut stale = fork(handle.id());
        stale["clientRequestId"] = json!("stale");
        stale["sourcePoint"] = json!({"type":"run","runId":old});
        assert_eq!(call(stale), Err(UNSTABLE));
        // Never silently substitute a previous safe reply for the selected one.
        assert_eq!(call(fork(handle.id())), Err(UNSTABLE));
        let safe = engine.adopt(launched(&here), here.model.clone());
        let mut unsupported = fork(safe.id());
        unsupported["targetRepositoryPath"] = json!(away.root);
        assert_eq!(call(unsupported), Err(INVALID));
        let active = std::cell::Cell::new(true);
        assert!(
            engine
                .transfer_supervised(&here, OWNER, fork(safe.id()), || active.replace(false))
                .is_err()
        );
        assert!(History::new(profile).load(&here.root).unwrap().is_empty());
        assert!(
            call(json!({"action":"status","threadId":safe.id()})).unwrap()["transfers"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        engine.shutdown();
    }
}
