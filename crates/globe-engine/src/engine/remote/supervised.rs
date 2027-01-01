//! Project-scoped commands. The delivery key is recorded before the prompt
//! leaves, so even a crash before the first turn cannot authorize a retry.
use super::{
    Accepted, Answer, ImageReceipt, Outcome, Pending, Rejection, Settings, Staged, SupervisedImage,
    answered, reply, stop,
};
use crate::{
    accounts::Provider,
    engine::{Engine, Feed, Lists, Reply, Space, ThreadHandle, lock},
    history::{Delivered, Delivery, LaunchOutput, Record, WorkspaceChoice},
    models::{Catalog, Model},
    thread::{Refusal, Thread},
};
use globe_core::{
    policy::{self, Capability},
    runtime::{InteractionMode, PI_RPC_ARGS, Permissions},
    session::RequestId,
    thread_group::ThreadGroup,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

impl Engine {
    pub fn can_operate_project(&self, project: &str) -> bool {
        let policy = policy::current();
        self.0.linked.is_none()
            && self
                .0
                .archive
                .as_ref()
                .is_some_and(|a| a.writable_root().is_some())
            && policy.allows(Capability::Remote)
            && policy.allows(Capability::McpGateway)
            && policy.check_mode(Permissions::Manual).is_ok()
            && self.service_ready(project)
    }
}

impl ThreadHandle {
    pub fn permits_outside_changes(&self, space: &Space, owner: Option<&str>) -> bool {
        self.engine.can_operate_project(&space.id())
            && self.read_open(|thread| {
                (thread.visible_in(space)
                    || owner.is_some_and(|owner| thread.owns_supervised_draft(space, owner)))
                    && thread.permits_outside_write(&self.engine.catalog())
                    && self.in_project(&lock(&self.engine.0.lists), space)
            }) == Some(true)
    }
}

impl Thread {
    pub fn permits_outside_write(&self, catalog: &Catalog) -> bool {
        let record = self.record();
        self.supervised()
            && record.opened()
            && record.valid_id()
            && record.side_chat_parent().is_none()
            && record.delegated_by().is_none()
            && record.interaction == InteractionMode::Default
            && self
                .agent_modes()
                .is_none_or(|modes| modes == (record.permissions, record.interaction))
            && !self.stopping()
            && !self.held()
            && self.save_error().is_none()
            && catalog.check_policy(self.active_choice()).is_ok()
            && catalog.check_policy(self.choice()).is_ok()
    }
}

const PREFIX: &str = "supervised.v1:";

/// Serialized inside the existing delivery ID, never in the prompt text.
#[derive(Clone, Serialize, Deserialize)]
pub struct SupervisedId {
    pub project: String,
    pub command: String,
    pub message: Option<String>,
    pub fingerprint: [u8; 32],
    pub launch: bool,
    /// Local parent thread ID or a host-minted, namespaced outside grant.
    /// Never accept a caller-supplied request ID as the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launched_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageReceipt>,
}

impl SupervisedId {
    pub(in crate::engine) fn encode(&self) -> Result<String, Rejection> {
        let json = serde_json::to_string(self).map_err(|_| Rejection::CouldNotSave)?;
        Ok(format!("{PREFIX}{json}"))
    }

    fn key(&self, images: &[SupervisedImage]) -> Result<String, Rejection> {
        if (!images.is_empty() && self.message.is_none())
            || !self
                .images
                .iter()
                .eq(images.iter().map(|image| &image.receipt))
        {
            return Err(Rejection::Invalid(
                "The attachment receipts do not match this message.",
            ));
        }
        self.encode()
    }

    pub fn from_delivery(id: &str) -> Option<Self> {
        serde_json::from_str(id.strip_prefix(PREFIX)?).ok()
    }

    pub(super) fn launches(id: &str) -> bool {
        Self::from_delivery(id).is_some_and(|id| id.launch)
    }

    pub(crate) fn queued(id: &str, asked: Delivered) -> bool {
        asked == Delivered::Queued && Self::follow_up(id)
    }

    pub(crate) fn follow_up(id: &str) -> bool {
        Self::from_delivery(id).is_some_and(|id| !id.launch && id.message.is_some())
    }

    fn keys(self) -> impl Iterator<Item = (String, Key)> {
        let project = self.project;
        std::iter::once((project.clone(), Key::Command(self.command)))
            .chain(self.message.map(|m| (project, Key::Message(m))))
    }
}

#[derive(Eq, Hash, PartialEq)]
enum Key {
    Command(String),
    Message(String),
}

/// A different body must not reuse either ID, even after a failed save.
#[derive(Default)]
pub(super) struct Claims {
    keys: HashSet<(String, Key)>,
    recent: VecDeque<String>,
}

impl Claims {
    pub(super) fn remember(&mut self, id: &str) {
        if let Some(id) = SupervisedId::from_delivery(id) {
            self.keys.extend(id.keys());
        }
    }

    pub(super) fn claim(&mut self, change: &str) -> bool {
        let Some(id) = SupervisedId::from_delivery(change) else {
            return true;
        };
        let keys = id.keys().collect::<Vec<_>>();
        if keys.iter().any(|key| self.keys.contains(key)) {
            // Only an unsaved launch can have a claim but no outcome. Reuse
            // both keys and stop the old refusal from evicting the new result.
            let Some(index) = self.recent.iter().position(|old| old == change) else {
                return false;
            };
            self.recent.remove(index);
            return true;
        }
        self.keys.extend(keys);
        true
    }

    // Durable outcomes live as long as their deliveries. Bound the rest,
    // including refused requests that never created a thread.
    pub(super) fn recent(&mut self, change: &str) -> Option<String> {
        if !change.starts_with(PREFIX) {
            return None;
        }
        self.recent.push_back(change.to_owned());
        if self.recent.len() <= 256 {
            return None;
        }
        let old = self.recent.pop_front()?;
        for key in SupervisedId::from_delivery(&old)?.keys() {
            self.keys.remove(&key);
        }
        Some(old)
    }
}

pub struct SupervisedLaunch<'a> {
    pub text: &'a str,
    pub title: &'a str,
    pub group: Option<ThreadGroup>,
    pub model: Model,
    pub interaction: InteractionMode,
    pub workspace: WorkspaceChoice,
}

/// The host can grant a single structured result independently of context
/// transfers. Only a matching outside owner may opt this launch into history.
#[derive(Default)]
pub struct LaunchGrants<'a> {
    pub history_owner: Option<&'a str>,
    pub output: Option<LaunchOutput>,
}

impl SupervisedId {
    fn belongs_to_outside(&self, owner: &str) -> bool {
        owner.strip_prefix("mcp:").is_some_and(|id| !id.is_empty())
            && self.launched_by.as_deref() == Some(owner)
    }
}

pub enum SupervisedAction<'a> {
    Send {
        text: &'a str,
        model: Model,
    },
    Queue {
        text: &'a str,
        model: Model,
    },
    Steer {
        text: &'a str,
        model: Model,
        turn: usize,
    },
    Restart {
        text: &'a str,
        model: Model,
        turn: usize,
    },
    Interrupt(usize),
    Answer(RequestId, Answer),
}

pub(super) fn built_in(model: &Model) -> bool {
    matches!(model.provider, Provider::Claude | Provider::Codex) && model.backend.is_none()
}

impl Engine {
    pub fn shared_acp(&self, model: &Model) -> bool {
        self.catalog().shared_acp(model)
    }

    pub fn can_queue_shared_acp(&self, thread: &Thread) -> bool {
        let catalog = self.catalog();
        thread.shared_acp_queue(&catalog) && thread.advertises_active_queue(&catalog)
    }

    pub fn can_restart_shared_acp(&self, thread: &Thread) -> bool {
        let catalog = self.catalog();
        thread.shared_acp_restart(&catalog) && thread.advertises_active_queue(&catalog)
    }

    pub fn can_read_direct_queue(&self, thread: &Thread) -> bool {
        thread.supervised() || thread.shared_acp_queue(&self.catalog())
    }

    pub fn live_steering(&self, thread: &Thread) -> bool {
        if thread.queue().live_turn().is_none() {
            return false;
        }
        let catalog = self.catalog();
        thread.direct_supervised(&catalog) && thread.supports_live_steering(&catalog)
    }

    /// An exact retry may no longer have an upload registration. Looking up
    /// its saved or pending receipt must never reserve either ID.
    pub fn supervised_outcome(&self, id: &SupervisedId) -> Option<Pending> {
        let key = id.encode().ok()?;
        lock(&self.0.outcomes)
            .entries
            .get_mut(&key)
            .map(Outcome::pending)
    }

    /// Only the caller that prepares a new record inside `once` may group it.
    /// A racing retry gets the same launch result without the creation ID.
    pub(in crate::engine) fn launch_independent(
        &self,
        space: &Space,
        id: &SupervisedId,
        launch: SupervisedLaunch<'_>,
        base: Option<&str>,
        output_schema: Option<serde_json::Value>,
    ) -> (Pending, Option<String>) {
        if !id.launch || id.project != space.id() || !built_in(&launch.model) {
            return (answered(Err(Rejection::SettingsChanged)), None);
        }
        let owner = id.launched_by.as_deref().and_then(|id| self.thread(id));
        if !owner.is_some_and(|parent| {
            parent.slot.space == id.project
                && parent.read_open(|t| t.open() && t.shares_history()) == Some(true)
        }) {
            return (answered(Err(Rejection::NotFound)), None);
        }
        let mut created = None;
        let prepare = |record: &mut Record| {
            created = Some(record.id.clone());
            // The active local owner opted in before requesting this launch.
            // Only the launch prompt is sent. The parent transcript stays put.
            record.history_off = false;
            record.launch_output = output_schema.map(|schema| {
                Box::new(LaunchOutput {
                    schema,
                    submitted: None,
                    outside_grant: None,
                })
            });
        };
        let pending = if id.message.is_none() {
            self.create_supervised_draft(space, id, launch, base, prepare)
        } else {
            self.launch_prepared(id, launch, Vec::new(), None, base, prepare)
        };
        (pending, created)
    }

    pub fn launch_outside_draft(
        &self,
        space: &Space,
        id: &SupervisedId,
        launch: SupervisedLaunch<'_>,
        requested_id: Option<&str>,
        base: Option<&str>,
        history_owner: Option<&str>,
    ) -> Pending {
        let Some(thread) = requested_id else {
            return answered(Err(Rejection::NotFound));
        };
        if !id.launch
            || id.message.is_some()
            || !id
                .launched_by
                .as_deref()
                .is_some_and(|owner| id.belongs_to_outside(owner))
            || history_owner.is_some_and(|owner| !id.belongs_to_outside(owner))
            || id.project != space.id()
            || !built_in(&launch.model)
            || !launch.text.is_empty()
            || launch.group.is_some()
        {
            return answered(Err(Rejection::SettingsChanged));
        }
        self.create_supervised_draft(space, id, launch, base, |record| {
            record.id = thread.to_owned();
            record.history_off = history_owner.is_none();
        })
    }

    /// A promptless launch needs a durable ownership receipt before the desktop
    /// can see the draft. It has no provider session or initial turn.
    fn create_supervised_draft(
        &self,
        space: &Space,
        id: &SupervisedId,
        launch: SupervisedLaunch<'_>,
        base: Option<&str>,
        prepare: impl FnOnce(&mut Record),
    ) -> Pending {
        let key = match id.key(&[]) {
            Ok(key) => key,
            Err(error) => return answered(Err(error)),
        };
        let create = || {
            let model = launch.model;
            model.validate().map_err(Rejection::Failed)?;
            self.catalog()
                .check_policy(&model)
                .map_err(Rejection::Failed)?;
            globe_core::policy::current()
                .check_mode(Permissions::Manual)
                .map_err(Rejection::Failed)?;
            {
                let lists = lock(&self.0.lists);
                if lists.closed
                    || !lists.spaces.contains(space)
                    || !lists.loaded.contains(&space.root)
                    || lists.damaged.contains(&space.root)
                {
                    return Err(Rejection::Busy);
                }
            }
            let mut record = if launch.workspace == WorkspaceChoice::NewWorktree {
                Record::new_worktree(space.root.clone(), base.unwrap_or("HEAD").into())
            } else {
                Record::new_in_workspace(space.root.clone(), WorkspaceChoice::Project)
            };
            record
                .supervised_draft_base
                .clone_from(&record.worktree_base);
            record.model = Some(model);
            record.permissions = Permissions::Manual;
            record.interaction = launch.interaction;
            record.title = launch.title.to_owned();
            let generated = record.id.clone();
            prepare(&mut record);
            let _reservation = (record.id != generated)
                .then(|| self.reserve_draft(&record, false))
                .transpose()?;
            record.deliveries.push(Delivery {
                id: key.clone(),
                turn: None,
                followup: None,
                cancelled: false,
                asked: Delivered::Thread,
            });
            record.touch();
            let archive = self.0.archive.as_ref().ok_or(Rejection::CouldNotSave)?;
            archive
                .save(&record, Vec::new())
                .recv_blocking()
                .map_err(|_| Rejection::OutcomeUnknown)?
                .map_err(|_| Rejection::CouldNotSave)?;
            let handle = self.adopt(record, space.model.clone());
            let started = Accepted::ThreadStarted(handle.id().to_owned());
            self.tell_desk(Feed::Created(handle));
            Ok(started)
        };
        self.once(&key, || Some(create()))
    }

    /// A successful receipt identifies the new thread after its prompt goes out.
    pub fn launch_supervised(
        &self,
        id: &SupervisedId,
        launch: SupervisedLaunch<'_>,
        images: Vec<SupervisedImage>,
    ) -> Pending {
        self.launch_supervised_as(id, launch, images, None)
    }

    /// A web or mobile draft already has a client-generated thread ID.
    pub fn launch_supervised_as(
        &self,
        id: &SupervisedId,
        launch: SupervisedLaunch<'_>,
        images: Vec<SupervisedImage>,
        requested_id: Option<&str>,
    ) -> Pending {
        self.launch_supervised_at(
            id,
            launch,
            images,
            requested_id,
            None,
            LaunchGrants::default(),
        )
    }

    /// The caller resolves a local branch in the authorized project before launch.
    pub fn launch_supervised_at(
        &self,
        id: &SupervisedId,
        launch: SupervisedLaunch<'_>,
        images: Vec<SupervisedImage>,
        requested_id: Option<&str>,
        base: Option<&str>,
        grants: LaunchGrants<'_>,
    ) -> Pending {
        if grants
            .history_owner
            .is_some_and(|owner| !id.belongs_to_outside(owner))
        {
            return answered(Err(Rejection::SettingsChanged));
        }
        self.launch_prepared(id, launch, images, requested_id, base, |record| {
            record.history_off = grants.history_owner.is_none();
            record.launch_output = grants.output.map(Box::new);
        })
    }

    fn launch_prepared(
        &self,
        id: &SupervisedId,
        launch: SupervisedLaunch<'_>,
        images: Vec<SupervisedImage>,
        requested_id: Option<&str>,
        base: Option<&str>,
        prepare: impl FnOnce(&mut Record),
    ) -> Pending {
        if !id.launch {
            return answered(Err(Rejection::SettingsChanged));
        }
        if !built_in(&launch.model) {
            let catalog = self.catalog();
            if id.launched_by.is_some()
                || !catalog.shared_acp_for(&launch.model, launch.interaction)
                || (!images.is_empty()
                    && !catalog
                        .command_for(&launch.model)
                        .is_some_and(|a| a.uses_acp()))
            {
                return answered(Err(Rejection::SettingsChanged));
            }
        }
        let key = match id.key(&images) {
            Ok(key) => key,
            Err(error) => return answered(Err(error)),
        };
        let settings = Settings {
            model: launch.model,
            effort: None,
            permissions: Permissions::Manual,
        };
        self.start_with(
            &key,
            &id.project,
            launch.text,
            &images,
            settings,
            |record| {
                if let Some(id) = requested_id {
                    record.id = id.to_owned();
                }
                record.title = launch.title.to_owned();
                record.group = launch.group;
                record.interaction = launch.interaction;
                prepare(record);
                record.workspace_choice = launch.workspace;
                if launch.workspace == WorkspaceChoice::NewWorktree {
                    record.worktree_base = Some(base.unwrap_or("HEAD").into());
                }
                Delivered::Prompt
            },
        )
    }
}

impl Thread {
    pub(in crate::engine) fn supports_live_steering(&self, catalog: &Catalog) -> bool {
        let model = self.active_choice();
        (built_in(model) && model.provider == Provider::Codex)
            || (catalog.shared_acp(model)
                && catalog
                    .command_for(model)
                    .is_some_and(|agent| agent.arguments() == PI_RPC_ARGS))
    }

    pub fn owns_supervised_draft(&self, space: &Space, owner: &str) -> bool {
        let record = self.record();
        if !record.unsent()
            || !self.open()
            || record.project != space.root
            || !self.supervised()
            || record.board_agent().is_some()
            || record.has_draft()
        {
            return false;
        }
        let [delivery] = record.deliveries.as_slice() else {
            return false;
        };
        let expected = if record.supervised_draft_base.is_some() {
            WorkspaceChoice::NewWorktree
        } else {
            WorkspaceChoice::Project
        };
        delivery.asked == Delivered::Thread
            && delivery.turn.is_none()
            && !delivery.cancelled
            && self.workspace_choice() == expected
            && record.worktree_base == record.supervised_draft_base
            && record.worktree().is_none()
            && SupervisedId::from_delivery(&delivery.id).is_some_and(|launch| {
                launch.launch
                    && launch.message.is_none()
                    && launch.project == space.id()
                    && launch.launched_by.as_deref() == Some(owner)
            })
    }

    fn check_supervised(
        &self,
        space: &Space,
        catalog: &Catalog,
        owner: Option<&str>,
    ) -> Result<(), Rejection> {
        let record = self.record();
        if !record.opened()
            || record.project != space.root
            || !self.open()
            || record
                .repository_fork()
                .is_some_and(|fork| owner.is_none() || !fork.authorized(self))
        {
            return Err(Rejection::NotFound);
        }
        if record.unsent() && !owner.is_some_and(|owner| self.owns_supervised_draft(space, owner)) {
            return Err(Rejection::NotFound);
        }
        if self.record().board_agent().is_some()
            || !self.direct_supervised(catalog)
            || (owner.is_some() && !self.supervised())
        {
            return Err(Rejection::SettingsChanged);
        }
        Ok(())
    }

    /// Check both the current agent and the selection for the next prompt.
    pub fn supervised(&self) -> bool {
        self.no_grants() && built_in(self.active_choice()) && built_in(self.choice())
    }

    /// The paired device can also operate an exact, explicitly shared ACP selection.
    pub fn direct_supervised(&self, catalog: &Catalog) -> bool {
        self.supervised()
            || (self.no_grants()
                && self.record().board_agent().is_none()
                && self
                    .agent_modes()
                    .is_none_or(|(_, interaction)| interaction == self.record().interaction)
                && self.active_choice() == self.choice()
                && catalog.shared_acp_for(self.choice(), self.record().interaction)
                && catalog
                    .command_for(self.choice())
                    .is_some_and(|agent| agent.installed(&self.record().project)))
    }

    pub(crate) fn shared_acp_queue(&self, catalog: &Catalog) -> bool {
        catalog
            .command_for(self.choice())
            .is_some_and(|agent| agent.uses_acp())
            && self.direct_supervised(catalog)
    }

    fn shared_acp_restart(&self, catalog: &Catalog) -> bool {
        catalog
            .command_for(self.choice())
            .is_some_and(|agent| agent.supports_restart())
            && self.direct_supervised(catalog)
    }

    fn no_grants(&self) -> bool {
        self.record().origin.is_none()
            && self.record().permissions == Permissions::Manual
            && self.still_running_on().is_none()
            && self.allowed().is_empty()
    }
}

fn active_rejection(refusal: Refusal) -> Rejection {
    match refusal {
        Refusal::Outdated | Refusal::Idle => Rejection::TurnEnded,
        other => other.into(),
    }
}

impl ThreadHandle {
    /// An old handle can outlive a closed thread.
    pub fn read_open<T>(&self, look: impl FnOnce(&Thread) -> T) -> Option<T> {
        let inner = self.lock();
        (!inner.closed).then(|| look(&inner.thread))
    }

    pub(in crate::engine) fn in_project(&self, lists: &Lists, space: &Space) -> bool {
        !lists.closed
            && lists.spaces.contains(space)
            && (self.engine.0.archive.is_none() || lists.loaded.contains(&space.root))
            && lists
                .threads
                .get(self.id())
                .is_some_and(|slot| Arc::ptr_eq(slot, &self.slot))
    }

    /// Check the displayed target and choose the action under the same lock
    /// that sends it. A caller can only queue explicitly, with the current selection.
    pub fn act_supervised<'a>(
        &self,
        space: &Space,
        id: &SupervisedId,
        images: Vec<SupervisedImage>,
        choose: impl FnOnce(&Thread, &Catalog) -> Result<SupervisedAction<'a>, Rejection>,
    ) -> Pending {
        self.act_supervised_from(space, id, images, None, choose)
    }

    pub fn act_supervised_from<'a>(
        &self,
        space: &Space,
        id: &SupervisedId,
        images: Vec<SupervisedImage>,
        owner: Option<&str>,
        choose: impl FnOnce(&Thread, &Catalog) -> Result<SupervisedAction<'a>, Rejection>,
    ) -> Pending {
        let Ok(_prompts) = self.engine.remote_submission() else {
            return answered(Err(Rejection::Busy));
        };
        if id.launch
            || id.project != self.slot.space
            || id.project != space.id()
            || !self.in_project(&lock(&self.engine.0.lists), space)
        {
            return answered(Err(Rejection::NotFound));
        }
        let key = match id.key(&images) {
            Ok(key) => key,
            Err(error) => return answered(Err(error)),
        };
        self.engine.once(&key, || {
            let mut staged = match Staged::prepare(&images, || {
                self.read_open(|thread| {
                    thread.check_supervised(space, &self.engine.catalog(), owner)?;
                    thread
                        .archive()
                        .and_then(|a| a.writable_pictures_folder(thread.record()))
                        .ok_or(Rejection::CouldNotSave)
                })
                .ok_or(Rejection::NotFound)?
            }) {
                Ok(staged) => staged,
                Err(error) => return Some(Err(error)),
            };
            self.client(|inner, catalog| {
                let thread = &mut inner.thread;
                if inner.closed {
                    return Err(Rejection::NotFound);
                }
                thread.check_supervised(space, catalog, owner)?;
                let action = choose(thread, catalog)?;
                let lists = lock(&self.engine.0.lists);
                if !self.in_project(&lists, space) {
                    return Err(Rejection::NotFound);
                }
                let queue = matches!(action, SupervisedAction::Queue { .. });
                let restart = matches!(action, SupervisedAction::Restart { .. });
                if thread.active_provider() == Provider::Acp
                    && images.iter().any(|image| image.receipt.kind == "image")
                    && !thread
                        .acp_images()
                        .unwrap_or(matches!(action, SupervisedAction::Send { .. }))
                {
                    return Err(Rejection::SettingsChanged);
                }
                match action {
                    SupervisedAction::Steer { text, model, turn }
                    | SupervisedAction::Restart { text, model, turn } => {
                        if id.message.is_none() {
                            return Err(Rejection::Invalid("A message ID is required."));
                        }
                        let supported = if restart {
                            built_in(&model)
                                || (model == *thread.choice() && thread.shared_acp_restart(catalog))
                        } else {
                            thread.supports_live_steering(catalog)
                                && (images.is_empty() || built_in(&model))
                        };
                        if thread.active_choice() != thread.choice()
                            || model != thread.model(catalog)
                            || !supported
                        {
                            return Err(Rejection::SettingsChanged);
                        }
                        if thread.record().turn_count().checked_sub(1) != Some(turn)
                            || !thread.record().session.turn_open()
                            || thread.agent().is_none()
                        {
                            return Err(Rejection::TurnEnded);
                        }
                        if !thread.can_launch(&model, catalog) {
                            return Err(Rejection::ProviderMissing);
                        }
                        if restart {
                            let save = thread
                                .restart_supervised(
                                    catalog,
                                    staged.message(text),
                                    key.clone(),
                                    turn,
                                )
                                .map_err(active_rejection)?;
                            staged.keep();
                            self.wait_for(Reply::Queued(key.clone(), save));
                        } else {
                            let target = thread
                                .queue()
                                .live_turn()
                                .ok_or(Rejection::TurnEnded)?
                                .to_owned();
                            thread
                                .steer_supervised(
                                    catalog,
                                    staged.message(text),
                                    key.clone(),
                                    &target,
                                )
                                .map_err(active_rejection)?;
                            staged.keep();
                        }
                        Ok(None)
                    }
                    SupervisedAction::Send { text, model }
                    | SupervisedAction::Queue { text, model } => {
                        if thread.held()
                            || (!queue
                                && (thread.at_work()
                                    || thread.can_queue()
                                    || !thread.queue().is_empty()))
                        {
                            return Err(Rejection::Busy);
                        }
                        // The shell displays the running agent. A local model change
                        // must not send a remote prompt to a different provider.
                        if thread.active_choice() != thread.choice()
                            || model != thread.model(catalog)
                            || !(built_in(&model)
                                || (catalog.shared_acp(&model)
                                    && ((!queue && images.is_empty())
                                        || thread.shared_acp_queue(catalog))))
                        {
                            return Err(Rejection::SettingsChanged);
                        }
                        if !thread.can_launch(&model, catalog) {
                            return Err(Rejection::ProviderMissing);
                        }
                        if queue {
                            if id.message.is_none() {
                                return Err(Rejection::Invalid("A queued message needs an ID."));
                            }
                            if thread.agent().is_none() || !thread.record().session.turn_open() {
                                return Err(Rejection::TurnEnded);
                            }
                            if model.provider == Provider::Acp {
                                thread
                                    .check_active_queue(catalog)
                                    .map_err(active_rejection)?;
                            }
                            let save = thread.enqueue_supervised(
                                catalog,
                                staged.message(text),
                                key.clone(),
                            )?;
                            staged.keep();
                            self.wait_for(Reply::Queued(key.clone(), save));
                            return Ok(None);
                        }
                        if thread.record().unsent() {
                            thread.set_instructions(space.instructions);
                        }
                        thread.submit_as(
                            catalog,
                            staged.message(text),
                            Some((key.clone(), Delivered::Prompt)),
                        )?;
                        staged.keep();
                        inner.theirs = Some(text.into());
                        Ok(None)
                    }
                    _ if !images.is_empty() => {
                        Err(Rejection::Invalid("Only messages accept attachments."))
                    }
                    SupervisedAction::Interrupt(turn) => stop(thread, turn).map(Some),
                    SupervisedAction::Answer(request, answer) => {
                        reply(inner, catalog, &request, &answer).map(Some)
                    }
                }
            })
            .transpose()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn racing_draft_launches_return_one_creation_id_for_grouping() {
        use crate::archive::Worker;

        let dir = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let window = Engine::new(Some(Worker::start(dir.path().join("data"))));
        let engine = window.test_owner();
        let space = Space {
            root: project.path().canonicalize().unwrap(),
            name: "Example".into(),
            symbol: "E".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: None,
        };
        engine.set_spaces(vec![space.clone()]);
        engine.loaded(&space.root);
        let mut record = Record::new(space.root.clone());
        record
            .session
            .import_exchange("Review".into(), "Ready".into());
        record.sources.insert(0, Default::default());
        let parent = engine.adopt(record, space.model.clone());
        let id = SupervisedId {
            project: space.id(),
            command: "draft".into(),
            message: None,
            fingerprint: [0; 32],
            launch: true,
            launched_by: Some(parent.id().into()),
            images: Vec::new(),
        };
        let request = || {
            let draft = SupervisedLaunch {
                title: "Review",
                group: None,
                text: "",
                model: space.model.clone(),
                interaction: InteractionMode::Default,
                workspace: WorkspaceChoice::Project,
            };
            engine.launch_independent(&space, &id, draft, None, None)
        };
        let (denied, created) = request();
        assert_eq!(denied.recv_blocking().unwrap(), Err(Rejection::NotFound));
        assert!(created.is_none());
        parent
            .desk(crate::thread::Action::SetHistory {
                index: 0,
                enabled: true,
            })
            .unwrap();
        let launch = || {
            let (pending, created) = request();
            (pending.recv_blocking().unwrap().unwrap(), created)
        };
        let ((first, a), (second, b)) = std::thread::scope(|scope| {
            let other = scope.spawn(launch);
            (launch(), other.join().unwrap())
        });
        assert_eq!(first, second);
        assert_ne!(a.is_some(), b.is_some());
        let child = a.or(b).unwrap();
        assert_eq!(first, Accepted::ThreadStarted(child.clone()));
        assert!(engine.thread(&child).unwrap().read(Thread::shares_history));
        window.shutdown();
    }
}
