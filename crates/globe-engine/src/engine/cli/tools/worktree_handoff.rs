use super::{
    DesktopAction, Reply, Thread, ThreadHandle, desktop, devices::Owner, lock, project_create,
};
use crate::engine::{Lists, Space, cli::workflows::Confirmation, serve};
use globe_core::{
    git,
    policy::{self, Capability},
    readable::visible,
    runtime::{
        InteractionMode, Permissions,
        repositories::{self, actions::HandoffSetup},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs, io,
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[cfg(test)]
mod tests;

const STALE: &str = "Worktree handoff requires the original live Full access turn in a local project outside plan mode.";
const BUSY: &str = "Use the project checkout and clear drafts, queued prompts, questions, side chats and background work before handing off.";
const CHANGED: &str = "The project or worktree changed during handoff.";
const UNSAVED: &str =
    "Globe could not confirm the worktree save. Check the thread before continuing.";
const RETRY: &str = "Setup is only available for a fresh checkout. To recover a pending handoff, omit runSetupScript and review the worktree before running setup manually.";
const DISCONNECTED: &str = "The desktop that reviewed setup disconnected.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupReview {
    pub project: PathBuf,
    pub details: String,
    pub actions: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundSetup>,
}

// The desktop accepts this once, only after approving the matching review.
// Keep scripts, private variables and this binding out of the agent receipt.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackgroundSetup {
    pub id: uuid::Uuid,
    pub stamp: String,
    pub count: usize,
    pub root: PathBuf,
    pub start: String,
    pub branch: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Handoff {
    branch: String,
    base_ref: Option<String>,
    #[serde(default)]
    start_from_origin: bool,
    #[serde(default)]
    fetch_from_origin: bool,
    #[serde(default)]
    run_setup_script: bool,
    #[serde(
        default,
        deserialize_with = "sparse_directories",
        skip_serializing_if = "Option::is_none"
    )]
    sparse_directories: Option<git::SparseCheckout>,
}

fn sparse_directories<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<git::SparseCheckout>, D::Error> {
    git::SparseCheckout::deserialize(de).map(Some)
}

#[derive(PartialEq)]
struct Caller {
    owner: Owner,
    space: Space,
    profile: PathBuf,
    root: PathBuf,
}

impl Caller {
    fn still_open(&self, parent: &ThreadHandle, thread: &Thread, lists: &Lists) -> bool {
        parent.in_project(lists, &self.space)
            && !lists.damaged.contains(&self.space.root)
            && !lists.side_chats.contains_key(parent.id())
            && thread.open()
            && thread.record().turn_count() == self.owner.turn
            && !thread.record().has_draft()
            && thread.queue().is_empty()
            && thread.save_error().is_none()
            && thread
                .archive()
                .is_some_and(|a| a.worktree_root(thread.record()) == self.root)
    }

    fn check_setup(
        &self,
        parent: &ThreadHandle,
        target: &git::Target,
        desktop: &serve::Port,
    ) -> Result<(), String> {
        if !desktop.connected() {
            return Err(DISCONNECTED.into());
        }
        let policy = policy::current();
        policy.require(Capability::Desktop)?;
        policy.check_mode(Permissions::Bypass)?;
        let ready = parent.read_open(|thread| {
            let record = thread.record();
            let permitted = parent
                .engine
                .catalog()
                .check_policy(thread.active_choice())
                .is_ok();
            permitted
                && self.still_open(parent, thread, &lock(&parent.engine.0.lists))
                && record.permissions == Permissions::Bypass
                && record.interaction == InteractionMode::Default
                && record.origin.is_none()
                && record.handoff_root.as_ref() == Some(&target.root)
                && record.worktree() == Some(&target.tree)
        });
        if ready != Some(true) {
            return Err("The requesting thread changed before setup.".into());
        }
        Ok(())
    }

    fn active(
        parent: &ThreadHandle,
        thread: &Thread,
        key: &str,
        peer: &UnixStream,
    ) -> Result<Self, String> {
        if parent.engine.0.linked.is_some() || !serve::there(peer) || !thread.permits_tools(key) {
            return Err(STALE.into());
        }
        let owner = project_create::owner(parent, thread).map_err(|_| STALE)?;
        if !thread.can_handoff() || thread.check_active_queue(&parent.engine.catalog()).is_err() {
            return Err(BUSY.into());
        }
        let record = thread.record();
        let archive = thread.archive().ok_or(UNSAVED)?;
        let profile = archive.writable_root().ok_or(UNSAVED)?.to_owned();
        let root = archive.worktree_root(record);
        if !record.valid_id() || root != profile.join("worktrees").join(parent.id()) {
            return Err(STALE.into());
        }
        let lists = lock(&parent.engine.0.lists);
        let space = lists
            .spaces
            .iter()
            .find(|s| s.root == record.project)
            .ok_or(STALE)?;
        if !parent.in_project(&lists, space)
            || lists.damaged.contains(&record.project)
            || lists.side_chats.contains_key(parent.id())
        {
            return Err(STALE.into());
        }
        Ok(Self {
            owner,
            space: space.clone(),
            profile,
            root,
        })
    }
}

struct Setup {
    plan: HandoffSetup,
    desktop: Arc<serve::Port>,
    stop: git::Stop,
}

impl Setup {
    fn request(
        parent: &ThreadHandle,
        profile: &Path,
        project: &Path,
        root: &Path,
    ) -> Result<Self, String> {
        if !root
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Err(RETRY.into());
        }
        Ok(Self {
            plan: HandoffSetup::read(profile, project)?,
            desktop: lock(&parent.engine.0.served)
                .clone()
                .ok_or("Open Globe ADE on the desktop to review setup.")?,
            stop: git::Stop::default(),
        })
    }
}

impl Handoff {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let peer = peer.ok_or(STALE)?;
        if self.fetch_from_origin && !self.start_from_origin {
            return Err("Use fetchFromOrigin only with startFromOrigin set to true.".into());
        }
        let sparse = self.sparse_directories.as_ref();
        if sparse.is_some()
            && (visible(&self.branch) != self.branch
                || self
                    .base_ref
                    .as_ref()
                    .is_some_and(|base| visible(base) != *base))
        {
            return Err("Choose a visible branch name for sparse checkout review.".into());
        }
        let active = |thread: &Thread| -> Result<Caller, String> {
            let caller = Caller::active(parent, thread, key, peer)?;
            let index = caller.owner.turn.checked_sub(1).ok_or(STALE)?;
            if sparse.is_some() && thread.record().prompt_id(index).is_some() {
                return Err("Only a turn started locally can request a sparse handoff.".into());
            }
            if self.run_setup_script && thread.record().prompt_id(index).is_some() {
                return Err("Only a turn started locally can request worktree setup.".into());
            }
            Ok(caller)
        };
        let before = parent.read_open(active).ok_or(STALE)??;
        let project = &before.space.root;
        let profile = before.profile.canonicalize().map_err(|_| UNSAVED)?;
        if profile.starts_with(project)
            || project.starts_with(&profile)
            || !repositories::single_repository(&profile, project)
        {
            return Err("Choose one Git repository outside Globe's profile.".into());
        }
        let source = project_create::Folder::resolve(project)?;
        let original =
            git::checkout_identity(project)?.ok_or("The project must be a Git repository.")?;
        let copies = profile.join("worktrees");
        match fs::DirBuilder::new().mode(0o700).create(&copies) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err("Cannot create Globe's managed worktree folder.".into()),
        }
        if copies.canonicalize().ok().as_ref() != Some(&copies) {
            return Err("Globe's managed worktree folder cannot be a link.".into());
        }
        let destination = project_create::Folder::resolve(&copies)?;
        let root = copies.join(parent.id());
        let setup = if self.run_setup_script {
            if visible(&self.branch) != self.branch {
                return Err("Choose a visible branch name for setup review.".into());
            }
            Some(Setup::request(parent, &profile, project, &root)?)
        } else {
            None
        };
        let unchanged = || -> Result<(), String> {
            source.recheck(project)?;
            destination.recheck(&copies)?;
            if before.profile.canonicalize().ok().as_ref() != Some(&profile)
                || git::checkout_identity(project)?.as_ref() != Some(&original)
                || !repositories::single_repository(&profile, project)
            {
                return Err(CHANGED.into());
            }
            Ok(())
        };
        let current = || -> Result<(), String> {
            unchanged()?;
            if parent.read_open(active).ok_or(STALE)?? != before {
                return Err(STALE.into());
            }
            if let Some(setup) = &setup {
                if !setup.desktop.connected() {
                    return Err(DISCONNECTED.into());
                }
                setup.plan.recheck(&profile, project)?;
            }
            Ok(())
        };
        let ask =
            |request| desktop::private(parent, key, Some(peer), request, Duration::from_secs(300));
        let approve = |action: &str, details: String| -> Result<(), String> {
            let review = Confirmation {
                project: project.clone(),
                action: action.into(),
                details,
            };
            let answer = ask(DesktopAction::Confirm(Box::new(review.clone())))?;
            if !matches!(answer, Reply::Tool(ref value) if review.accepts(value)) {
                return Err("The reviewed worktree handoff was not approved.".into());
            }
            Ok(())
        };
        let disconnected = || !serve::there(peer);
        let remote = if self.start_from_origin {
            let base = self.base_ref.as_deref();
            let tip = if self.fetch_from_origin {
                let branch = original.handoff_branch(&self.branch, base)?;
                approve(
                    "Fetch branch for review",
                    format!(
                        "Fetch {} into temporary storage for a new branch named {}?\n\nSource: {}\n\nOrbit will ask again before importing the commit or moving this chat. The project’s tracking refs and FETCH_HEAD stay unchanged.",
                        branch.short_reference(),
                        self.branch,
                        branch.destination()?
                    ),
                )?;
                current()?;
                let tip = branch.fetch(project, disconnected)?;
                current()?;
                tip
            } else {
                original.remote_handoff(&self.branch, base)?
            };
            Some(tip)
        } else {
            None
        };
        let local_start = || original.local_handoff_commit(&self.branch, self.base_ref.as_deref());
        let reviewed = if setup.is_some() || sparse.is_some() {
            current()?;
            Some(match &remote {
                Some(tip) => tip.commit().to_owned(),
                None => local_start()?,
            })
        } else {
            None
        };
        let layout = if let Some(directories) = sparse {
            let start = reviewed.as_deref().ok_or(CHANGED)?;
            directories.review(project, start, remote.as_ref())?;
            format!(
                "\n\nOnly these directories will be checked out, including their tracked contents. Root files are omitted. Globe cannot snapshot, recreate or merge this sparse checkout.\n  {}",
                directories.directories().join("\n  ")
            )
        } else {
            String::new()
        };
        if remote.is_some() || sparse.is_some() {
            let (selection, commit) = match &remote {
                Some(tip) => {
                    let how = if self.fetch_from_origin {
                        format!(
                            "Globe will recheck {} at {} before importing the reviewed commit. If the branch has moved, the handoff will stop.",
                            tip.source.short_reference(),
                            tip.source.destination()?
                        )
                    } else {
                        format!(
                            "This is the last fetched copy of {}. It may be out of date. Globe will not contact the remote.",
                            tip.source.reference
                        )
                    };
                    (
                        format!("from {}. {how}", tip.source.short_reference()),
                        tip.commit(),
                    )
                }
                None => (
                    format!("from local {}.", self.base_ref.as_deref().unwrap_or("HEAD")),
                    reviewed.as_deref().ok_or(CHANGED)?,
                ),
            };
            let how = if setup.is_some() {
                "Globe will ask separately before running setup."
            } else {
                "Globe will not run setup scripts."
            };
            approve(
                "Move chat to worktree",
                format!(
                    "Create {} {selection} {how}\n\nCommit: {commit}\nWorktree: {}{layout}\n\nThis ends the current turn. Uncommitted files stay in the original checkout.",
                    self.branch,
                    root.display()
                ),
            )?;
        }
        let mut background = None;
        if let Some(setup) = &setup {
            current()?;
            let start = reviewed.as_deref().ok_or(CHANGED)?;
            let count = setup.plan.background().count();
            background = (count != 0).then(|| BackgroundSetup {
                id: uuid::Uuid::new_v4(),
                stamp: setup.plan.stamp(),
                count,
                root: root.clone(),
                start: start.to_owned(),
                branch: self.branch.clone(),
            });
            let review = SetupReview {
                background: background.clone(),
                project: project.clone(),
                details: format!(
                    "Move this chat to branch {} and end the current turn.\n\nCommit: {start}\nWorktree: {}{layout}",
                    self.branch,
                    root.display(),
                ),
                actions: setup
                    .plan
                    .scripts()
                    .filter(|s| !s.asynchronous)
                    .chain(setup.plan.background().map(|approval| approval.script()))
                    .map(|s| (s.name.clone(), s.command.clone()))
                    .collect(),
            };
            let expected = serde_json::to_value(&review).map_err(|e| e.to_string())?;
            let answer = ask(DesktopAction::WorktreeSetup(Box::new(review)))?;
            if !matches!(answer, Reply::Tool(value) if value == expected) {
                return Err("The reviewed worktree setup was not approved.".into());
            }
        }
        if let Some(tip) = &remote
            && self.fetch_from_origin
        {
            current()?;
            tip.check_remote_tip(project, disconnected)?;
        }
        let reservation = parent
            .slot
            .starting_child
            .try_lock()
            .map_err(|_| "A worktree handoff or child launch is already in progress.")?;
        current()?;
        if let Some(start) = &reviewed
            && remote.is_none()
            && local_start()? != *start
        {
            return Err("The local base moved. Review the new commit before handing off.".into());
        }
        if let Some(tip) = &remote
            && self.fetch_from_origin
        {
            tip.import_fetched(project, disconnected)?;
            current()?;
        }
        let pending = original
            .create_handoff(
                project,
                &root,
                &self.branch,
                self.base_ref.as_deref(),
                remote.as_ref(),
                sparse.zip(reviewed.as_deref()),
            )
            .map_err(|why| {
                format!(
                    "{why} Check {} and the local branch before retrying.",
                    root.display()
                )
            })?;
        let target = &pending.target;
        let verified = || -> Result<(), String> {
            unchanged()?;
            pending.verify_handoff()
        };
        let kept = |why: String| {
            format!(
                "{why} The checkout was left at {} for review.",
                root.display()
            )
        };
        if let Some(start) = &reviewed {
            if setup.is_some() && !pending.fresh {
                return Err(kept(RETRY.into()));
            }
            if target.tree.start != *start {
                return Err(kept(CHANGED.into()));
            }
            current().map_err(kept)?;
        } else {
            unchanged().map_err(kept)?;
        }
        let (agent, runtime) = parent
            .client(|inner, _| {
                if inner.closed || active(&inner.thread)? != before {
                    return Err(STALE.to_owned());
                }
                let turn = before.owner.turn.checked_sub(1).ok_or(STALE)?;
                inner
                    .thread
                    .stop_for_handoff(turn, setup.as_ref().map(|s| s.stop.clone()))
                    .map_err(|_| STALE.to_owned())
            })
            .map_err(kept)?;
        // Interrupting the caller also ends its MCP connection. The host now
        // owns completion, even if the receipt cannot reach the old provider.
        drop(reservation);
        parent.join_stopped_agent(agent, runtime);
        let result = verified()
            .and_then(|()| {
                let saved = parent
                    .client(|inner, _| {
                        let thread = &mut inner.thread;
                        let lists = lock(&parent.engine.0.lists);
                        if inner.closed || !before.still_open(parent, thread, &lists) {
                            return None;
                        }
                        let saving = thread.bind_handoff(target.tree.clone(), root.clone())?;
                        let (send, saved) = async_channel::bounded(1);
                        parent.wait_for(crate::engine::Reply::Save(saving, Some(send)));
                        Some(saved)
                    })
                    .ok_or(CHANGED)?;
                saved
                    .recv_blocking()
                    .map_err(|_| UNSAVED)?
                    .map_err(|_| UNSAVED)?;
                verified()
            })
            .map_err(kept);
        if let Err(why) = &result {
            parent.client(|inner, _| inner.thread.finish_checkout_change(&result));
            return Err(why.clone());
        }
        // Setup may make the checkout dirty. Bind it durably first and never
        // replay any of the actions on recovery or on the next prompt.
        let setup_result = setup.map(|setup| -> Result<usize, String> {
            setup.plan.run(&profile, target, &setup.stop, || {
                unchanged()?;
                pending.verify_handoff_target()?;
                before.check_setup(parent, target, &setup.desktop)
            })?;
            pending.verify_handoff_target()?;
            let Some(request) = background else {
                return Ok(0);
            };
            unchanged()?;
            setup.plan.recheck(&profile, project)?;
            before.check_setup(parent, target, &setup.desktop)?;
            if setup.stop.stopped() {
                return Err("Setup was cancelled.".into());
            }
            let count = request.count;
            let active = || setup.desktop.connected() && !setup.stop.stopped();
            let answer = desktop::dispatch(
                parent,
                DesktopAction::QueueSetup(Box::new(request), setup.plan.pin_checkout(target)?),
                Duration::from_secs(30),
                Some(&active),
            )?;
            if !matches!(answer, Reply::Tool(value) if value == count) {
                return Err("The desktop could not confirm background setup.".into());
            }
            Ok(count)
        });
        let (setup_status, finished) = match setup_result {
            None => (json!({"status":"skipped"}), Ok(())),
            Some(Ok(0)) => (json!({"status":"completed"}), Ok(())),
            Some(Ok(count)) => (
                json!({"status":"queued","background":count,"detail":"Blocking setup finished. Check Run on the desktop for background progress or to stop a command."}),
                Ok(()),
            ),
            Some(Err(why)) => {
                let detail = "Setup failed. The worktree was kept. Review it before continuing. Setup will not run again automatically.";
                (
                    json!({"status":"failed","detail":detail}),
                    Err(format!("{why} {detail}")),
                )
            }
        };
        pending.finish_handoff();
        parent.client(|inner, _| inner.thread.finish_checkout_change(&finished));
        let base = remote
            .as_ref()
            .map(|tip| tip.source.base.as_str())
            .or(target.tree.base.as_deref());
        let mut note = "The handoff ended this turn. Send the next message to continue in the worktree with a fresh provider session. Uncommitted changes remain in the project checkout.".to_owned();
        if let Some(tip) = &remote {
            if self.fetch_from_origin {
                note.push_str(&format!(
                    " Globe fetched {} at {} without updating tracking refs or FETCH_HEAD.",
                    tip.source.short_reference(),
                    tip.commit()
                ));
            } else {
                note.push_str(&format!(
                    " Globe used the saved copy of {} at {} without contacting the remote.",
                    tip.source.reference,
                    tip.commit()
                ));
            }
        }
        let mut receipt = json!({
            "worktreePath":root, "branch":target.tree.branch, "baseRef":base,
            "startedFromOrigin":remote.is_some(), "fetchedFromOrigin":self.fetch_from_origin,
            "startCommit":target.tree.start, "setupScript":setup_status,
            "continuation":{"status":"skipped"},
            "note":note
        });
        if let Some(directories) = sparse {
            receipt["sparseDirectories"] = json!(directories);
        }
        Ok(Reply::Tool(receipt))
    }
}
