//! A transfer belongs to its destination. Its receipt and the inherited history
//! or pending excerpts reach the archive together.
mod repository;

use super::{
    DesktopAction, Reply, Thread, ThreadHandle, attachments, desktop, environment, independent,
    is_plan, lock,
};
use crate::{
    engine::{Feed, Inner, Rejection, Space, SupervisedId, cli, serve, transfer_locks},
    history::{ContextTransfer, RepositoryFork, TransferCheckout, TransferState},
};
use globe_core::{
    git::{Checked, Target, Workspace},
    policy::{self, Capability},
    readable::visible,
    runtime::repositories,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    os::unix::net::UnixStream,
    path::{Component, Path, PathBuf},
    time::Duration,
};

const MISSING: &str = "Choose this thread or a supervised thread you launched in this project.";
const UNSTABLE: &str =
    "Choose a completed reply in this thread. Use its runId from t3_thread_read.";
const CHANGED: &str = "Use the latest saved reply and keep the original Globe worktree and its nested repositories clean and unchanged.";

fn checkout_at(thread: &Thread, turn: usize) -> Result<Option<Box<TransferCheckout>>, Rejection> {
    let record = thread.record();
    let Some(tree) = record.worktree() else {
        return Ok(None);
    };
    if !record.valid_id()
        || thread.action_store().is_none()
        || tree.subdir.components().any(
            |part| !matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")),
        )
        || record.turn_count().checked_sub(1) != Some(turn)
        || thread.saving_reply().is_some()
        || record.parent().is_some()
        || record.handoff_root.is_some()
    {
        return Err(Rejection::Invalid(CHANGED));
    }
    let (_, checkpoint) = record
        .sources
        .get(&turn)
        .and_then(|s| s.checkpoints())
        .ok_or(Rejection::Invalid(CHANGED))?;
    Ok(Some(Box::new(TransferCheckout {
        thread: thread.id().to_owned(),
        run: record.run_id(turn),
        tree: tree.clone(),
        checkpoint: checkpoint.clone(),
    })))
}

impl TransferCheckout {
    fn verify(&self, caller: &ThreadHandle, project: &Path) -> Result<(&str, PathBuf), Rejection> {
        policy::current()
            .require(Capability::Desktop)
            .map_err(Rejection::Failed)?;
        let archive = caller.engine.archive().ok_or(Rejection::CouldNotSave)?;
        let profile = archive
            .writable_root()
            .ok_or(Rejection::CouldNotSave)?
            .canonicalize()
            .map_err(|_| Rejection::Invalid(CHANGED))?;
        let root = profile.join("worktrees").join(&self.thread);
        if project.canonicalize().ok().as_deref() != Some(project)
            || profile.starts_with(project)
            || project.starts_with(&profile)
            || root.canonicalize().as_ref().ok() != Some(&root)
            || !repositories::tracked_in_checkpoint(&profile, project, &self.checkpoint)
        {
            return Err(Rejection::Invalid(CHANGED));
        }
        let target = Target {
            project: project.to_owned(),
            root,
            tree: self.tree.clone(),
        };
        let head = self
            .checkpoint
            .verify_clean_checkout(&target)
            .map_err(|_| Rejection::Invalid(CHANGED))?;
        Ok((head, Workspace::Worktree(target).path()))
    }

    fn approve(
        &self,
        caller: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
        project: &Path,
        merge: Option<&str>,
    ) -> Result<(), Rejection> {
        let (head, folder) = self.verify(caller, project)?;
        let (action, effect) = match merge {
            None => ("Fork worktree conversation", "Copy the conversation to a supervised thread in the project folder. Its first prompt starts a fresh provider session.".to_owned()),
            Some(run) => ("Merge fork context", format!("Include filtered excerpts through {run} in the next ordinary prompt in this worktree.")),
        };
        let branch = &self.tree.branch;
        let safe = |s: &str| !s.chars().any(char::is_control) && visible(s) == s;
        if !project.to_str().is_some_and(safe)
            || !folder.to_str().is_some_and(safe)
            || !safe(branch)
        {
            return Err(Rejection::Invalid(CHANGED));
        }
        let mut details = format!(
            "{effect} No files or branches will change.\n\nWorktree run: {}\nWorking folder: {}\nBranch: {branch}\nCommit: {head}",
            self.run,
            folder.display()
        );
        for name in self.checkpoint.repositories() {
            if !safe(name) {
                return Err(Rejection::Invalid(CHANGED));
            }
            details.push_str("\nNested repository: ");
            details.push_str(name);
        }
        let review = cli::workflows::Confirmation {
            project: project.to_owned(),
            action: action.into(),
            details,
        };
        confirm(caller, key, peer, review)
    }
}

fn confirm(
    caller: &ThreadHandle,
    key: &str,
    peer: Option<&UnixStream>,
    review: cli::workflows::Confirmation,
) -> Result<(), Rejection> {
    let reply = desktop::private(
        caller,
        key,
        peer,
        DesktopAction::Confirm(Box::new(review.clone())),
        Duration::from_secs(300),
    )
    .map_err(Rejection::Failed)?;
    if !matches!(reply, Reply::Tool(ref value) if review.accepts(value)) {
        return Err(Rejection::Invalid("The context transfer was not approved."));
    }
    Ok(())
}

impl ThreadHandle {
    // Runs on the checkout worker, outside the sending thread's lock.
    pub(in crate::engine) fn check_transfer(&self, cwd: &Checked) -> Result<(), String> {
        let Some((expected, project)) = self.read(|thread| {
            thread
                .checking_transfer()
                .map(|checkout| (checkout.clone(), thread.record().project.clone()))
        }) else {
            return Ok(());
        };
        let parent = self
            .engine
            .thread(&expected.thread)
            .filter(|h| h.slot.space == self.slot.space)
            .ok_or(CHANGED)?;
        if self.id() != parent.id() {
            let _ = parent.opened().recv_blocking();
        }
        let current = || {
            self.engine.service_ready(&self.slot.space)
                && parent.read_open(|t| {
                    t.open()
                        && t.record().opened()
                        && !t.held()
                        && !t.session_lost()
                        && !t.stopping()
                        && t.save_error().is_none()
                        && t.shares_history()
                        && t.supervised()
                        && !is_plan(t)
                        && t.record().project == project
                        && (self.id() == parent.id() || !t.at_work() && !t.has_unsettled_work())
                        && t.record()
                            .turn_count()
                            .checked_sub(1)
                            .and_then(|i| checkout_at(t, i).ok().flatten())
                            .as_deref()
                            == Some(&expected)
                }) == Some(true)
        };
        if !current() {
            return Err(CHANGED.into());
        }
        let (_, folder) = expected.verify(self, &project).map_err(|_| CHANGED)?;
        let destination = if self.id() == parent.id() {
            &folder
        } else {
            &project
        };
        if cwd.path() != destination || !current() {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    action: Action,
    environment_id: Option<String>,
    thread_id: Option<String>,
    source_point: Option<Point>,
    target_thread_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "repository::path",
        skip_serializing_if = "Option::is_none"
    )]
    target_repository_path: Option<PathBuf>,
    title: Option<String>,
    client_request_id: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Fork,
    MergeBack,
    Status,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Point {
    LatestStable {},
    Run { run_id: String },
    Checkpoint { checkpoint_id: String },
}

pub(super) struct LinkedWrite {
    pub(super) run: String,
    pub(super) client: String,
    pub(super) parent: Option<String>,
}

impl Request {
    pub(super) fn readonly(&self) -> bool {
        self.action == Action::Status
    }

    fn turn(&self, source: &Thread) -> Result<usize, Rejection> {
        let turn = match &self.source_point {
            None | Some(Point::LatestStable {}) => source.last_completed_reply(),
            Some(Point::Run { run_id }) => source.record().turn_for_run(run_id),
            Some(Point::Checkpoint { checkpoint_id }) => {
                source.record().turn_for_checkpoint(checkpoint_id)
            }
        }
        .ok_or(Rejection::Invalid(UNSTABLE))?;
        if source.saving_reply() == Some(turn)
            || !source.can_transfer_after(turn)
            || source
                .record()
                .sources
                .get(&turn)
                .is_none_or(|s| s.external_author.is_some())
        {
            return Err(Rejection::Invalid(UNSTABLE));
        }
        Ok(turn)
    }

    pub(super) fn run(
        self,
        caller: &ThreadHandle,
        key: &str,
        change: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        if let Some(id) = self.environment_id.as_deref().filter(|id| *id != "local") {
            let invalid = "On a linked server use status with threadId, or a write with a specific source run and clientRequestId. Only merge_back takes a targetThreadId.";
            if self.target_repository_path.is_some()
                || self.title.is_some()
                || self.target_thread_id.is_some() != (self.action == Action::MergeBack)
            {
                return Err(invalid.into());
            }
            let write = match (self.action, self.source_point, self.client_request_id) {
                (Action::Status, None, None) => None,
                (Action::Fork | Action::MergeBack, Some(Point::Run { run_id }), Some(request)) => {
                    Some(LinkedWrite {
                        run: run_id,
                        client: request,
                        parent: self.target_thread_id,
                    })
                }
                _ => return Err(invalid.into()),
            };
            return environment::transfer(
                caller,
                key,
                peer,
                id.to_owned(),
                self.thread_id.ok_or(invalid)?,
                write,
            );
        }
        if self.target_repository_path.is_some()
            && (self.action != Action::Fork
                || matches!(self.source_point, Some(Point::Checkpoint { .. })))
        {
            return Err(
                "Use targetRepositoryPath only for a project-folder fork at a completed run."
                    .into(),
            );
        }
        if self.title.is_some() && self.action != Action::Fork
            || self.target_thread_id.is_some() != (self.action == Action::MergeBack)
            || self.readonly() && self.source_point.is_some()
        {
            return Err("Use title only for fork, sourcePoint only for writes and targetThreadId only for merge_back.".into());
        }
        if self.title.as_deref().is_some_and(|s| {
            s.trim().is_empty() || s.chars().count() > 120 || s.chars().any(char::is_control)
        }) {
            return Err("Use a single-line title of at most 120 characters.".into());
        }
        let engine = &caller.engine;
        let space = engine
            .spaces()
            .into_iter()
            .find(|space| space.id() == caller.slot.space)
            .filter(|_| engine.service_ready(&caller.slot.space))
            .ok_or(MISSING)?;
        let selected = self.thread_id.as_deref().unwrap_or(caller.id());
        let source = if selected == caller.id() {
            caller.clone()
        } else {
            independent::find(caller, selected, false)?
        };
        let active = || {
            caller.read_open(|t| {
                t.permits_tools(key)
                    && t.open()
                    && t.shares_history()
                    && (self.readonly() || t.supervised() && !is_plan(t))
            }) == Some(true)
        };
        if !active() {
            return Err("This session cannot transfer history.".into());
        }
        if self.readonly() {
            let transfers = status(caller, selected)?;
            if !active() {
                return Err(MISSING.into());
            }
            return Ok(Reply::Tool(json!({"transfers":transfers})));
        }
        let destination = self.target_thread_id.as_deref().map(|id| {
            if id == caller.id() || id == selected || selected == caller.id() {
                return Err("Merge a fork into its idle parent. The running caller cannot be the destination.".into());
            }
            independent::find(caller, id, false)
        }).transpose()?;
        let turn = caller
            .read_open(|t| t.record().turn_count())
            .ok_or(MISSING)?;
        let mut id = independent::receipt(
            caller,
            self.client_request_id.as_deref().unwrap_or(change),
            true,
            &("transfer", &self),
        )?;
        id.command = id.command.replacen("orbit.launch.", "orbit.transfer.", 1);
        id.message = None;
        if destination.is_some() {
            id.launch = false;
            id.launched_by = None;
        }
        let encoded = id.encode().map_err(|_| cli::UNKNOWN)?;
        let pending = engine.control_once(&encoded, true, || {
            if !space.root.is_dir() || space.root.canonicalize().as_ref().ok() != Some(&space.root)
            {
                return Err(Rejection::Invalid(
                    "The project folder is missing or has moved.",
                ));
            }
            if selected != caller.id() {
                let _ = source.opened().recv_blocking();
            }
            if let Some(target) = &destination {
                let _ = target.opened().recv_blocking();
            }
            let authorize = |checkout: Option<&TransferCheckout>,
                             repository: Option<&RepositoryFork>| {
                let verify = || {
                    if let Some(checkout) = checkout {
                        checkout.verify(caller, &space.root)?;
                    }
                    if let Some(fork) = repository {
                        fork.verify(caller, &space.root)?;
                    }
                    Ok(())
                };
                let (owner, other, target) = transfer_locks::acquire(verify, || {
                    let owner = caller.try_for_transfer()?;
                    let other = (selected != caller.id())
                        .then(|| source.try_for_transfer())
                        .transpose()?;
                    let target = destination
                        .as_ref()
                        .map(ThreadHandle::try_for_transfer)
                        .transpose()?;
                    Ok((owner, other, target))
                })?;
                attachments::validate_caller(&owner, key, turn)?;
                if !independent::batch::available(&owner.thread)
                    || !engine.service_ready(&caller.slot.space)
                    || !caller.in_project(&lock(&engine.0.lists), &space)
                {
                    return Err(Rejection::Invalid(
                        "Start a transfer from a regular conversation in the project folder.",
                    ));
                }
                eligible(&owner.thread, &space, &engine.catalog(), false)?;
                if let Some(guard) = &other {
                    check(&source, caller, &space, guard)?;
                    eligible(
                        &guard.thread,
                        &space,
                        &engine.catalog(),
                        destination.is_some(),
                    )?;
                }
                Ok((owner, other, target))
            };
            if let Some(target) = &destination {
                let proposal = |checkout, repository| {
                    let (owner, other, inner) = authorize(checkout, repository)?;
                    let source = &other.as_ref().ok_or(Rejection::Invalid(MISSING))?.thread;
                    let inner = inner.ok_or(Rejection::Invalid(MISSING))?;
                    check(target, caller, &space, &inner)?;
                    eligible(&inner.thread, &space, &engine.catalog(), false)?;
                    let model = inner.thread.model(&engine.catalog());
                    let transfer = merge(source, self.turn(source)?, &inner.thread, model)?;
                    let repository = source.record().repository_fork().cloned();
                    Ok::<_, Rejection>((owner, other, inner, transfer, repository))
                };
                let joining = engine.0.profile_saves.joining();
                let (owner, other, inner, transfer, repository) = proposal(None, None)?;
                let (_joining, _profile, owner, other, mut inner) = if transfer.checkout.is_some()
                    || repository.is_some()
                {
                    drop((inner, other, owner, joining));
                    if let Some(checkout) = &transfer.checkout {
                        checkout.approve(
                            caller,
                            key,
                            peer,
                            &space.root,
                            Some(&transfer.source_run),
                        )?;
                    }
                    let reviewed = repository
                        .as_ref()
                        .map(|fork| {
                            fork.confirm_return(
                                caller,
                                key,
                                peer,
                                &space.root,
                                target.id(),
                                &transfer,
                            )
                        })
                        .transpose()?;
                    let joining = engine.0.profile_saves.joining();
                    let profile = reviewed.as_ref().map(|_| engine.0.profile_saves.stable());
                    let (owner, other, inner, current, from) =
                        proposal(transfer.checkout.as_deref(), reviewed.as_ref())?;
                    if current != transfer || from != repository || !peer.is_some_and(serve::there)
                    {
                        return Err(Rejection::Invalid(
                            "The reviewed transfer changed. Review it again.",
                        ));
                    }
                    (joining, profile, owner, other, inner)
                } else {
                    (joining, None, owner, other, inner)
                };
                let mut proposed = inner.thread.record().clone();
                proposed.transfers.insert(encoded.clone(), transfer.clone());
                let saved = inner
                    .thread
                    .archive()
                    .ok_or(Rejection::CouldNotSave)?
                    .save(&proposed, Vec::new());
                drop(other);
                drop(owner);
                // Keep the idle target reserved until the write succeeds. A
                // rejected save cannot leave context for an unrelated send.
                saved
                    .recv_blocking()
                    .map_err(|_| Rejection::OutcomeUnknown)?
                    .map_err(|_| Rejection::CouldNotSave)?;
                let reply = transfer.reply(target.id());
                inner.thread.install_transfer(encoded.clone(), transfer);
                target.carry_out(&mut inner, crate::engine::By::Client);
                return Ok(reply);
            }
            let (owner, other, _) = authorize(None, None)?;
            let thread = other.as_ref().map_or(&owner.thread, |guard| &guard.thread);
            let through = self.turn(thread)?;
            if thread.delivery_checkout().is_some() {
                return Err(Rejection::Invalid(
                    "Send the fork's first message before copying its context.",
                ));
            }
            let checkout = checkout_at(thread, through)?;
            let copy = self
                .target_repository_path
                .as_deref()
                .map(|path| thread.repository_copy(through).map(|copy| (path, copy)))
                .transpose()
                .map_err(Rejection::Failed)?;
            let branch = thread
                .transfer_after(through)
                .ok_or(Rejection::Invalid(UNSTABLE))?;
            // The authorized snapshot owns its history and archive. Copying
            // attachments may take time and must not stall either conversation.
            let model = thread.choice().clone();
            let source_run = thread.record().run_id(through);
            drop(other);
            drop(owner);
            if let Some(checkout) = &checkout {
                checkout.approve(caller, key, peer, &space.root, None)?;
            }
            let repository = if let Some((path, copy)) = copy {
                let fork = repository::resolve(caller, &space.root, path)?;
                let review = fork.review(&space.root, &source_run, &copy, self.title.as_deref())?;
                confirm(caller, key, peer, review)?;
                Some((fork, copy))
            } else {
                None
            };
            let joining = engine.0.profile_saves.joining();
            let staged = branch
                .stage_project_fork(checkout.as_ref().map(|c| &c.checkpoint), |record| {
                    let state = if let Some((fork, copy)) = &repository {
                        fork.install(record, copy, &model)
                    } else {
                        TransferState::Fork {
                            native: record.resume(&model).is_some(),
                        }
                    };
                    if let Some(title) = &self.title {
                        record.title = title.trim().to_owned();
                    }
                    record.permissions = super::Permissions::Manual;
                    record.model = Some(model.clone());
                    record.transfers.insert(
                        encoded.clone(),
                        ContextTransfer {
                            source: selected.to_owned(),
                            source_run: source_run.clone(),
                            turn: through,
                            sequence: record.session.event_count(),
                            checkout: checkout.clone(),
                            state,
                        },
                    );
                })
                .map_err(Rejection::Failed)?;
            let profile = repository.as_ref().map(|_| engine.0.profile_saves.stable());
            let (owner, other, _) = authorize(
                checkout.as_deref(),
                repository.as_ref().map(|(fork, _)| fork),
            )?;
            let thread = other.as_ref().map_or(&owner.thread, |guard| &guard.thread);
            if thread.choice() != &model
                || self.turn(thread)? != through
                || thread.record().run_id(through) != source_run
                || checkout_at(thread, through)? != checkout
                || (checkout.is_some() || repository.is_some()) && !peer.is_some_and(serve::there)
            {
                return Err(Rejection::Invalid(UNSTABLE));
            }
            if let Some((fork, expected)) = &repository {
                if thread.repository_copy(through).as_ref() != Ok(expected) {
                    return Err(Rejection::Invalid(UNSTABLE));
                }
                if !fork.authorized(thread) {
                    return Err(Rejection::Invalid(repository::CHANGED));
                }
            }
            let record = staged.publish().map_err(Rejection::Failed)?;
            drop(other);
            drop(owner);
            drop(profile);
            let reply = record.transfers[&encoded].reply(&record.id);
            let handle = engine.adopt_joined(record, space.model.clone(), joining);
            engine.tell_desk(Feed::Created(handle));
            Ok(reply)
        });
        cli::accepted(pending)?;
        let reply = engine.control_result(&encoded).ok_or(cli::UNKNOWN)?;
        let target = independent::find(
            caller,
            reply["targetThreadId"].as_str().ok_or(cli::UNKNOWN)?,
            false,
        )?;
        if !active()
            || !engine.service_ready(&caller.slot.space)
            || source.read_open(|t| t.open() && t.shares_history()) != Some(true)
            || target.read_open(|t| t.open() && t.shares_history()) != Some(true)
        {
            return Err(MISSING.into());
        }
        Ok(Reply::Tool(reply))
    }
}

fn check(
    handle: &ThreadHandle,
    caller: &ThreadHandle,
    space: &Space,
    guard: &Inner,
) -> Result<(), Rejection> {
    let lists = lock(&caller.engine.0.lists);
    if guard.closed
        || !handle.in_project(&lists, space)
        || lists.damaged.contains(&space.root)
        || independent::owned(caller, &guard.thread, false).is_none()
    {
        return Err(Rejection::Invalid(MISSING));
    }
    Ok(())
}

fn merge(
    source: &Thread,
    through: usize,
    target: &Thread,
    model: super::Model,
) -> Result<ContextTransfer, Rejection> {
    let parent = source
        .record()
        .parent()
        .filter(|parent| parent.thread == target.id() && parent.turn > 0)
        .ok_or(Rejection::Invalid(
            "Only a direct fork can merge back into its parent.",
        ))?;
    let record = target.record();
    let checkout = checkout_at(target, parent.turn - 1)?;
    let inherited = source
        .record()
        .transfers
        .values()
        .find(|t| matches!(t.state, TransferState::Fork { .. }))
        .and_then(|t| t.checkout.as_ref());
    if source.record().worktree().is_some() || inherited != checkout.as_ref() {
        return Err(Rejection::Invalid(CHANGED));
    }
    if target.at_work()
        || target.has_unsettled_work()
        || record.has_draft()
        || record.goes_on_ms.is_some()
    {
        return Err(Rejection::Invalid(
            "Finish work and clear the target draft and queue before merging.",
        ));
    }
    if record
        .transfers
        .values()
        .any(|t| matches!(t.state, TransferState::Pending { .. }))
    {
        return Err(Rejection::Invalid(
            "The target already has pending context. Send its next message first.",
        ));
    }
    let same_parent = if let Some(fork) = source.record().repository_fork() {
        fork.inherited_from(source, target, parent.turn)
    } else {
        source.record().session.turns().get(..parent.turn)
            == record.session.turns().get(..parent.turn)
    };
    if through < parent.turn || !same_parent {
        return Err(Rejection::Invalid(
            "Choose a new reply after the fork and keep the original parent history.",
        ));
    }
    let text = source
        .fork_excerpts(parent.turn, through)
        .ok_or(Rejection::Invalid(
            "The selected fork reply has no shareable text.",
        ))?;
    Ok(ContextTransfer {
        source: source.id().to_owned(),
        source_run: source.record().run_id(through),
        turn: through,
        sequence: record.session.event_count(),
        checkout,
        state: TransferState::Pending {
            text,
            next: record.turn_count(),
            model,
        },
    })
}

fn eligible(
    thread: &Thread,
    space: &Space,
    catalog: &crate::models::Catalog,
    returning: bool,
) -> Result<(), Rejection> {
    let record = thread.record();
    catalog
        .check_policy(thread.choice())
        .map_err(Rejection::Failed)?;
    catalog
        .check_policy(thread.active_choice())
        .map_err(Rejection::Failed)?;
    globe_core::policy::current()
        .check_mode(record.permissions)
        .map_err(Rejection::Failed)?;
    if thread.archive().and_then(|a| a.writable_root()).is_none() {
        return Err(Rejection::CouldNotSave);
    }
    if !thread.can_launch(&thread.model(catalog), catalog) {
        return Err(Rejection::ProviderMissing);
    }
    if !thread.open()
        || !record.opened()
        || record.unsent()
        || thread.held()
        || thread.session_lost()
        || thread.stopping()
        || thread.save_error().is_some()
        || !thread.shares_history()
        || is_plan(thread)
        || record.project != space.root
        || record.repository_fork().is_some() && !returning
        || (record.worktree().is_some() || record.repository_fork().is_some())
            && (thread.at_work()
                || thread.has_unsettled_work()
                || record.has_draft()
                || record.goes_on_ms.is_some())
        || record.worktree_base().is_some()
        || record.origin.is_some()
        || record.side_chat_parent().is_some()
        || record.side_context().is_some()
        || record.delegation().is_some()
        || !thread.supervised()
    {
        return Err(Rejection::Invalid(
            "Choose an open, supervised local conversation with history enabled. Clear worktree drafts and queues first.",
        ));
    }
    Ok(())
}

fn status(caller: &ThreadHandle, selected: &str) -> Result<Vec<Value>, String> {
    let mut visible = std::collections::HashSet::new();
    let mut transfers = Vec::new();
    for slot in caller
        .engine
        .slots()
        .into_iter()
        .filter(|s| s.space == caller.slot.space)
    {
        let _ = caller.engine.handle(slot).read_open(|thread| {
            if !thread.open()
                || !thread.shares_history()
                || thread.id() != caller.id() && independent::owned(caller, thread, false).is_none()
            {
                return;
            }
            visible.insert(thread.id().to_owned());
            for (key, transfer) in &thread.record().transfers {
                if thread.id() != selected && transfer.source != selected {
                    continue;
                }
                let Some(id) = SupervisedId::from_delivery(key) else {
                    continue;
                };
                let status = match transfer.state {
                    TransferState::Fork { native: true } => "resolved_native",
                    TransferState::Fork { native: false } | TransferState::RepositoryFork(_) => {
                        "resolved_portable"
                    }
                    TransferState::Pending { .. } => "pending",
                    TransferState::Consumed => "consumed",
                    TransferState::Superseded => "superseded",
                    TransferState::Failed => "failed",
                };
                let mut row = json!({"id":id.command, "sourceThreadId":transfer.source,
                    "targetThreadId":thread.id(),"status":status,
                    "sourcePoint":{"type":"run","runId":transfer.source_run}});
                if let TransferState::RepositoryFork(fork) = &transfer.state {
                    row["targetRepositoryPath"] = json!(fork.destination.path());
                }
                transfers.push(row);
            }
        });
    }
    if !visible.contains(selected) {
        return Err(MISSING.into());
    }
    transfers.retain(|t| {
        t["sourceThreadId"]
            .as_str()
            .is_some_and(|id| visible.contains(id))
    });
    transfers.sort_unstable_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(transfers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{archive::Worker, engine::Engine, history::Record};

    #[test]
    fn a_transfer_uses_only_the_current_version_of_a_replaced_reply() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::new(Some(Worker::start(root.path().join("profile"))));
        let mut record = Record::new(root.path().to_owned());
        record.session.import_exchange("first".into(), "old".into());
        let old = record.run_id(0);
        record.session = record.session.rewound_before(0);
        record
            .session
            .import_exchange("second".into(), "replacement".into());
        record.sources.insert(0, Default::default());
        let current = record.run_id(0);
        let handle = engine.adopt(record, Default::default());
        let turn = |id: String| {
            let request: Request = serde_json::from_value(json!({"action":"fork",
                "sourcePoint":{"type":"run","runId":id}}))
            .unwrap();
            handle.read(|source| request.turn(source))
        };
        assert!(turn(old).is_err());
        assert_eq!(turn(current), Ok(0));
        engine.shutdown();
    }
    #[test]
    fn a_cancelled_staged_fork_leaves_no_visible_history() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let engine = Engine::new(Some(Worker::start(profile.clone())));
        let mut record = Record::new(root.path().to_owned());
        record
            .session
            .import_exchange("from".into(), "answer".into());
        record.sources.insert(0, Default::default());
        let source = engine.adopt(record, Default::default());
        let history = crate::history::History::new(profile);
        let visible = || {
            history
                .list(root.path())
                .unwrap()
                .records
                .into_iter()
                .filter(|record| record.id != source.id())
                .count()
        };
        let stage = || {
            source
                .read(|t| t.fork_after(0, &[]))
                .unwrap()
                .stage_project_fork(None, |_| ())
                .unwrap()
        };
        let abandoned = stage();
        assert_eq!(visible(), 0);
        drop(abandoned);
        assert_eq!(visible(), 0);
        let published = stage().publish().unwrap();
        assert!(history.has(root.path(), &published.id));
        assert_eq!(visible(), 1);
        engine.shutdown();
    }
}
