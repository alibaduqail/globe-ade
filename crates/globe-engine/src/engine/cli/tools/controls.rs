use super::{
    InteractionMode, Model, Permissions, Provider, Reply, Thread, ThreadHandle, Visibility,
    independent, is_plan, tasks,
};
use crate::{
    engine::{Rejection, SupervisedId, cli},
    history::named_after,
    models::Catalog,
    thread::TopicSnooze,
};
use globe_core::{
    portable::shareable_text,
    session::{Outcome, TurnState},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const UNAVAILABLE: &str = "No accessible thread with that ID in this conversation.";
const INVALID_MODEL: &str = "Choose a provider and model from orchestrator_capabilities.";

pub(super) fn instance(provider: Provider, backend: Option<&str>) -> &str {
    backend.unwrap_or(match provider {
        Provider::Claude => "claudeAgent",
        Provider::Codex => "codex",
        Provider::Acp => "acp",
    })
}

pub(super) fn runtime(permissions: Permissions) -> &'static str {
    match permissions {
        Permissions::Plan | Permissions::Manual => "approval-required",
        Permissions::Edits => "auto-accept-edits",
        Permissions::Auto => "auto",
        Permissions::Bypass => "full-access",
    }
}

pub(super) fn local(env: Option<&str>) -> Result<(), String> {
    if env.is_some_and(|id| id != "local") {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

fn target(parent: &ThreadHandle, key: &str, id: Option<&str>) -> Result<ThreadHandle, String> {
    let id = id.unwrap_or(parent.id());
    if id == parent.id() {
        independent::actor(parent, key)?;
        return Ok(parent.clone());
    }
    let target = tasks::child(parent, id).or_else(|_| independent::find(parent, id, false))?;
    let _ = target.opened().recv_blocking();
    independent::actor(parent, key)?;
    Ok(target)
}

fn authorized(t: &Thread, parent: &ThreadHandle, key: &str) -> bool {
    t.record().visibility == Visibility::Visible && in_scope(t, parent, key)
}

fn in_scope(t: &Thread, parent: &ThreadHandle, key: &str) -> bool {
    t.record().board_agent().is_none()
        && if t.id() == parent.id() {
            t.permits_tools(key)
        } else {
            tasks::shared_with(t, parent) || independent::owned(parent, t, false).is_some()
        }
}

pub(super) fn receipt(
    parent: &ThreadHandle,
    request: Option<&str>,
    change: &str,
    body: &impl Serialize,
) -> Result<SupervisedId, String> {
    let mut id = independent::receipt(parent, request.unwrap_or(change), false, body)?;
    id.command = id.command.replacen("orbit.send.", "orbit.send.control.", 1);
    id.message = None;
    Ok(id)
}

pub(super) fn once(
    parent: &ThreadHandle,
    key: &str,
    id: &SupervisedId,
    apply: impl FnOnce() -> Result<Value, Rejection>,
) -> Result<Reply, String> {
    let encoded = id.encode().map_err(|_| cli::UNKNOWN)?;
    cli::accepted(parent.engine.control_once(&encoded, false, apply))?;
    result(parent, key, &encoded)
}

fn result(parent: &ThreadHandle, key: &str, encoded: &str) -> Result<Reply, String> {
    independent::actor(parent, key)?;
    parent
        .engine
        .control_result(encoded)
        .map(Reply::Tool)
        .ok_or_else(|| cli::UNKNOWN.into())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Group {
    thread_id: Option<String>,
    environment_id: Option<String>,
    client_request_id: Option<String>,
    action: GroupAction,
    group: Option<globe_core::thread_group::ThreadGroup>,
    // Preserve the fingerprint of saved membership requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    snoozed_until: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum GroupAction {
    Group,
    Ungroup,
    Snooze,
    Unsnooze,
}

impl Group {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        change: &str,
    ) -> Result<Reply, String> {
        local(self.environment_id.as_deref())?;
        let enabled = || {
            parent
                .engine
                .thread_groups_enabled()
                .then_some(())
                .ok_or("Thread groups are off.")
        };
        enabled()?;
        let snooze = match (&self.action, &self.group, self.snoozed_until.as_deref()) {
            (GroupAction::Group, Some(group), None) => {
                group.validate()?;
                None
            }
            (GroupAction::Ungroup, None, None) => None,
            (GroupAction::Unsnooze, None, None) => Some(TopicSnooze::Wake),
            (GroupAction::Snooze, None, when) => {
                let until_ms = when
                    .map(|when| {
                        let at = when
                            .parse::<jiff::Timestamp>()
                            .map_err(|_| "Use an ISO timestamp for snoozedUntil.")?;
                        u64::try_from(at.as_millisecond()).map_err(|_| "Choose a future timestamp.")
                    })
                    .transpose()?;
                Some(TopicSnooze::Snooze { until_ms })
            }
            (_, _, Some(_)) => return Err("snoozedUntil requires snooze.".into()),
            _ => return Err("Supply a group only for the group action.".into()),
        };
        let handle = target(parent, key, self.thread_id.as_deref())?;
        let id = receipt(
            parent,
            self.client_request_id.as_deref(),
            change,
            &("group", &self),
        )?;
        let encoded = id.encode().map_err(|_| cli::UNKNOWN)?;
        let recorded = self.client_request_id.is_some();
        let pending = parent.engine.control_once(&encoded, recorded, || {
            if let Some(change) = snooze {
                let receipt = snooze_topic(
                    parent,
                    key,
                    &handle,
                    change,
                    recorded.then_some(encoded.as_str()),
                )?;
                return Ok(receipt.reply(handle.id(), &id.command));
            }
            let (send, saved) = async_channel::bounded(1);
            let receipt = handle.client(|inner, _| {
                let t = &mut inner.thread;
                if inner.closed || !authorized(t, parent, key) {
                    return Err(Rejection::NotFound);
                }
                if is_plan(t) {
                    return Err(Rejection::Busy);
                }
                if !parent.engine.thread_groups_enabled() {
                    return Err(Rejection::SettingsChanged);
                }
                let (receipt, saving) =
                    t.save_agent_group(self.group, recorded.then_some(encoded.as_str()))?;
                handle.wait_for(crate::engine::Reply::Save(saving, Some(send)));
                Ok(receipt)
            })?;
            saved
                .recv_blocking()
                .map_err(|_| Rejection::OutcomeUnknown)?
                .map_err(|_| Rejection::CouldNotSave)?;
            Ok(receipt.reply(handle.id(), &id.command))
        });
        cli::accepted(pending)?;
        enabled()?;
        result(parent, key, &encoded)
    }
}

fn snooze_topic(
    parent: &ThreadHandle,
    key: &str,
    anchor: &ThreadHandle,
    change: TopicSnooze,
    request: Option<&str>,
) -> Result<crate::history::GroupReceipt, Rejection> {
    let group_id = anchor
        .read_open(|t| t.record().group.as_ref().map(|g| g.id.clone()))
        .flatten()
        .ok_or(Rejection::NotFound)?;
    let allowed = |t: &Thread| in_scope(t, parent, key) && !is_plan(t);
    let candidates: Vec<_> = {
        let lists = super::lock(&parent.engine.0.lists);
        lists
            .listed
            .values()
            .filter(|row| {
                row.space == parent.slot.space
                    && row.summary.group.as_ref().is_some_and(|g| g.id == group_id)
                    && change.targets(&row.summary)
            })
            .map(|row| row.id.clone())
            .collect()
    };
    let members: Vec<_> = candidates
        .into_iter()
        .filter(|id| {
            parent
                .engine
                .thread(id)
                .and_then(|h| h.read_open(|t| in_scope(t, parent, key)))
                == Some(true)
        })
        .collect();
    if !members.iter().any(|id| id == anchor.id()) {
        return Err(Rejection::SettingsChanged);
    }
    let mut receipt = None;
    let mut saves = Vec::new();
    parent.act(crate::engine::By::Client, |inner| {
        if inner.closed
            || !allowed(&inner.thread)
            || inner.thread.held()
            || !parent.engine.service_ready(&parent.slot.space)
        {
            return Err(Rejection::NotFound);
        }
        parent.change_topic_snooze(
            &mut inner.thread,
            &group_id,
            &members,
            change,
            allowed,
            |handle, thread| {
                if handle.id() == anchor.id() {
                    receipt = Some(thread.group_receipt(request));
                }
                if let Some(saving) = thread.begin_save() {
                    let (send, saved) = async_channel::bounded(1);
                    handle.wait_for(crate::engine::Reply::Save(saving, Some(send)));
                    saves.push(saved);
                }
            },
        )?;
        Ok(())
    })?;
    if saves.len() != members.len() {
        return Err(Rejection::CouldNotSave);
    }
    for saved in saves {
        saved
            .recv_blocking()
            .map_err(|_| Rejection::OutcomeUnknown)?
            .map_err(|_| Rejection::CouldNotSave)?;
    }
    receipt.ok_or(Rejection::OutcomeUnknown)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Configure {
    thread_id: Option<String>,
    environment_id: Option<String>,
    model_selection: Option<Selection>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    instance_id: String,
    model: String,
    #[serde(default)]
    options: Options,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Options {
    #[serde(alias = "reasoningEffort")]
    effort: Option<String>,
}

impl Selection {
    fn apply(self, t: &mut Thread, catalog: &Catalog) -> Result<(), String> {
        let group = catalog
            .groups()
            .iter()
            .find(|g| instance(g.provider, g.backend.as_deref()) == self.instance_id)
            .ok_or(INVALID_MODEL)?;
        let model = Model {
            provider: group.provider,
            backend: group.backend.clone(),
            id: (self.model != "default").then_some(self.model),
        };
        model.validate()?;
        catalog.check_policy(&model)?;
        if model != *t.choice()
            && (model.id.is_some()
                && catalog.find(&model).is_none()
                && model.id != group.configured
                || model.provider == Provider::Acp && !catalog.shared_acp(&model))
        {
            return Err(INVALID_MODEL.into());
        }
        if model.provider == Provider::Acp
            && (t.record().permissions != Permissions::Manual
                || t.record().interaction != InteractionMode::Default)
            || is_plan(t)
        {
            return Err("Changing models cannot change permission modes.".into());
        }
        let effort = self.options.effort;
        if let Some(level) = &effort
            && !catalog.efforts(&model)?.contains(level)
        {
            return Err("Choose an effort level listed for this model.".into());
        }
        if *t.choice() == model && t.record().effort == effort {
            return Ok(());
        }
        if !t.open()
            || t.held()
            || t.busy()
            || t.record().session.turn_open()
            || t.save_error().is_some()
        {
            return Err("Wait for the thread to finish before changing models.".into());
        }
        t.set_model(catalog, model);
        if let Some(level) = effort {
            t.set_effort(level);
        } else if t.record().effort.is_some() {
            t.clear_effort();
        }
        Ok(())
    }
}

impl Configure {
    pub(super) fn readonly(&self) -> bool {
        self.model_selection.is_none()
    }

    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        local(self.environment_id.as_deref())?;
        let handle = target(parent, key, self.thread_id.as_deref())?;
        handle.client(|inner,catalog| {
            let t = &mut inner.thread;
            if inner.closed || !authorized(t,parent,key) { return Err(UNAVAILABLE.into()); }
            if let Some(selection) = self.model_selection {
                if t.id() != parent.id() && (!t.supervised() || !matches!(selection.instance_id.as_str(), "claudeAgent" | "codex")) {
                    return Err(INVALID_MODEL.into());
                }
                selection.apply(t,catalog)?;
            }
            let model = t.choice();
            let mut selection = json!({"instanceId":instance(model.provider,model.backend.as_deref()),
                "model":model.id.as_deref().unwrap_or("default")});
            if let Some(level) = &t.record().effort {
                selection["options"] = json!({"effort":level});
            }
            Ok(Reply::Tool(json!({"threadId":t.id(),"modelSelection":selection,
                "runtimeMode":runtime(t.record().permissions),"interactionMode":t.record().interaction})))
        })
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Rename,
    RegenerateTitle,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update {
    thread_id: Option<String>,
    environment_id: Option<String>,
    client_request_id: Option<String>,
    action: Action,
    title: Option<String>,
}

impl Update {
    fn title(&self, t: &Thread) -> Result<String, Rejection> {
        match (self.action, self.title.as_deref()) {
            (Action::Rename, Some(name))
                if !name.trim().is_empty()
                    && name.chars().count() <= 120
                    && !name.chars().any(char::is_control) =>
            {
                Ok(name.trim().into())
            }
            (Action::RegenerateTitle, None) if t.shares_history() => {
                let prompt = t
                    .record()
                    .session
                    .turns()
                    .iter()
                    .find_map(|turn| turn.prompt.as_deref())
                    .ok_or(Rejection::Invalid("There is no prompt to summarize."))?;
                let prompt = Thread::search_text(prompt, true);
                if prompt.trim().is_empty() || !shareable_text(&prompt) {
                    return Err(Rejection::Invalid(
                        "Choose a title for this private thread.",
                    ));
                }
                Ok(named_after(&prompt))
            }
            _ => Err(Rejection::Invalid(
                "Provide a single-line title up to 120 characters for rename. Omit it to regenerate.",
            )),
        }
    }

    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        change: &str,
    ) -> Result<Reply, String> {
        local(self.environment_id.as_deref())?;
        let handle = target(parent, key, self.thread_id.as_deref())?;
        let id = receipt(
            parent,
            self.client_request_id.as_deref(),
            change,
            &("title", &self),
        )?;
        once(parent, key, &id, || {
            handle.client(|inner, _| {
                let t = &mut inner.thread;
                if inner.closed || !authorized(t, parent, key) {
                    return Err(Rejection::NotFound);
                }
                if t.held() || is_plan(t) {
                    return Err(Rejection::Busy);
                }
                if t.save_error().is_some() {
                    return Err(Rejection::CouldNotSave);
                }
                let title = self.title(t)?;
                t.rename(&title)
                    .map_err(|_| Rejection::Invalid("Choose a nonempty title."))?;
                Ok(json!({
                    "threadId":t.id(),"action":self.action,"commandId":id.command,
                    "sequence":t.record().session.event_count(),"title":t.record().heading(),
                    "titleRegeneration":null,"linkedPullRequest":null,
                    "updatedAt":jiff::Timestamp::now().to_string()
                }))
            })
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Interrupt {
    thread_id: String,
    environment_id: Option<String>,
    client_request_id: Option<String>,
    run_id: Option<String>,
    reason: Option<String>,
    #[serde(default)]
    stop: bool,
}

impl Interrupt {
    fn reply(&self, run: Option<&str>, status: &str) -> Value {
        json!({"threadId":self.thread_id,"runId":run,"status":status})
    }

    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        change: &str,
    ) -> Result<Reply, String> {
        local(self.environment_id.as_deref())?;
        if self
            .reason
            .as_ref()
            .is_some_and(|reason| reason.chars().count() > 2000)
        {
            return Err("Keep the interrupt reason under 2001 characters.".into());
        }
        let handle = independent::find(parent, &self.thread_id, false)?;
        let _ = handle.opened().recv_blocking();
        independent::actor(parent, key)?;
        let id = receipt(
            parent,
            self.client_request_id.as_deref(),
            change,
            &("interrupt", &self),
        )?;
        once(parent, key, &id, || {
            handle.client(|inner, _| {
                let t = &mut inner.thread;
                if inner.closed || independent::owned(parent, t, false).is_none() || !t.open() {
                    return Err(Rejection::NotFound);
                }
                if t.held() {
                    return Err(Rejection::Busy);
                }
                let session = &t.record().session;
                let turns = session.turns();
                let active = turns.len().checked_sub(1).filter(|_| session.turn_open());
                if !self.stop
                    && let Some(wanted) = &self.run_id
                {
                    let idx = t.record().turn_for_run(wanted).ok_or(Rejection::NotFound)?;
                    if let TurnState::Finished(outcome) =
                        &turns.get(idx).ok_or(Rejection::NotFound)?.state
                    {
                        return Ok(self.reply(
                            Some(wanted),
                            match outcome {
                                Outcome::Completed => "completed",
                                Outcome::Interrupted => "interrupted",
                                Outcome::Failed { .. } => "failed",
                                Outcome::Abandoned => "cancelled",
                            },
                        ));
                    }
                    if Some(idx) != active {
                        return Err(Rejection::TurnEnded);
                    }
                }
                let run = active.map(|n| t.record().run_id(n));
                if active.is_none()
                    && !(self.stop
                        && (t.busy() || t.delegating() || t.watching() || !t.queue().is_empty()))
                {
                    Ok(self.reply(None, "no_active_run"))
                } else {
                    let stopped = match (self.stop, active) {
                        (true, _) => t.stop(),
                        (false, Some(n)) => t.interrupt_turn(n),
                        _ => unreachable!(),
                    };
                    if stopped.is_err()
                        && !t.stopping()
                        && !(self.stop && active.is_none() && !t.queue().is_empty())
                    {
                        return Err(Rejection::TurnEnded);
                    }
                    Ok(self.reply(run.as_deref(), "interrupt_requested"))
                }
            })
        })
    }
}
