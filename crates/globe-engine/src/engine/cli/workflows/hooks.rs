use super::issues::Watch;
use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use globe_core::policy::{self, Capability};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};
use subtle::ConstantTimeEq;

const LIMIT: usize = 64;
const PER_MINUTE: usize = 60;
const STALE: &str = "This webhook changed. Refresh it before trying again.";
pub const WEBHOOK_BODY_LIMIT: usize = 1 << 20;
pub const DELIVERY_HEADERS: [&str; 6] = [
    "x-github-delivery",
    "x-gitea-delivery",
    "x-gitlab-event-uuid",
    "linear-delivery",
    "webhook-id",
    "idempotency-key",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HookPath(String);

impl fmt::Debug for HookPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[private webhook]")
    }
}

impl HookPath {
    pub fn expose(&self) -> &str {
        &self.0
    }
    fn new_token() -> Self {
        Self(format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        ))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Hook {
    pub id: String,
    pub name: String,
    pub project: String,
    pub workflow: String,
    pub version: u32,
    pub revision: u64,
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<HookPath>,
    /// `issues` or `pullRequests` for a trigger that reads the project's
    /// tracker. It has no path, and nothing outside can start it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened: Option<String>,
    /// The tracker it reads, such as `github.com/acme/app`, fixed at its first look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracker: Option<String>,
    /// Why the last look started nothing, or paused the trigger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum HookChange {
    Pause,
    Resume,
    Rotate,
    Remove,
}

impl Hook {
    pub fn change(&self, change: HookChange) -> Action {
        Action::Hook {
            id: self.id.clone(),
            revision: self.revision,
            change,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registration {
    pub(super) hook: Hook,
    token: HookPath,
    recent: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) watch: Option<Watch>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum WebhookError {
    Missing,
    Disabled,
    Invalid,
    RateLimited,
    Unavailable,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookRequest {
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub query: String,
    pub body: String,
}

impl WebhookRequest {
    // A saved run's request passes too, whichever id header its hook keyed on.
    fn valid(&self) -> bool {
        matches!(self.method.as_str(), "GET" | "POST" | "PUT" | "PATCH")
            && self.query.len() <= 16 << 10
            && self.body.len() <= WEBHOOK_BODY_LIMIT
            && self.headers.iter().all(|(name, value)| {
                (Self::allowed_header(name) || Self::key_header(name))
                    && !value.chars().any(char::is_control)
            })
            && self
                .headers
                .iter()
                .map(|(k, v)| k.len() + v.len())
                .sum::<usize>()
                <= 16 << 10
    }

    pub fn allowed_header(name: &str) -> bool {
        DELIVERY_HEADERS.contains(&name)
            || matches!(
                name,
                "content-type"
                    | "x-github-event"
                    | "x-gitea-event"
                    | "x-gitlab-event"
                    | "x-linear-event"
            )
    }

    /// Allow specific delivery identifiers, never arbitrary request headers.
    /// The extra names are forwarded to a run only if its definition selected one.
    pub fn key_header(name: &str) -> bool {
        DELIVERY_HEADERS.contains(&name)
            || matches!(
                name,
                "x-delivery-id"
                    | "x-request-id"
                    | "x-event-id"
                    | "x-event-uuid"
                    | "x-webhook-id"
                    | "x-webhook-delivery"
                    | "x-webhook-delivery-id"
                    | "x-idempotency-key"
            )
    }
    fn admit(&mut self, key: Option<&str>) {
        self.headers.retain(|name, _| {
            Self::allowed_header(name) || key == Some(name.as_str()) || !Self::key_header(name)
        });
    }

    fn key(&self, id: &str, declared: Option<&str>) -> String {
        // A sender's id may contain private fields. Keep a fixed-width key in run lists.
        let key = declared
            .into_iter()
            .chain(DELIVERY_HEADERS)
            .find_map(|header| {
                let value = self.headers.get(header)?.trim();
                (!value.is_empty()).then(|| format!("{header}:{value}"))
            })
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        format!(
            "trigger:hook:{id}:{}",
            URL_SAFE_NO_PAD.encode(Sha256::digest(key.as_bytes()))
        )
    }
}

pub(super) fn valid_large_input(key: Option<&str>, input: &Value) -> bool {
    key.is_some_and(|k| k.starts_with("trigger:hook:") || k.starts_with("invoke:"))
        && WebhookRequest::deserialize(input).is_ok_and(|req| req.valid())
}

pub(super) fn policy_check() -> Result<(), String> {
    policy::current().require(Capability::WebhookTasks)
}

/// What the owner turns on under `name`: a webhook, or the tracker trigger of that kind.
fn declared(definition: &Definition, name: &str) -> Result<Option<&'static str>, String> {
    let openings = definition.openings();
    if openings.is_empty() {
        return definition.webhook_key(name).map(|_| None);
    }
    match definition.opening(name) {
        Some(opening) => Ok(Some(opening.kind.label())),
        None => {
            let names: Vec<_> = openings.iter().map(|o| o.name.as_str()).collect();
            Err(format!(
                "Name the trigger as the workflow declares it: {}.",
                names.join(", ")
            ))
        }
    }
}

impl Book {
    pub(super) fn hooks_valid(&self) -> bool {
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        self.hooks.len() <= LIMIT
            && self.hooks.iter().all(|entry| {
                let h = &entry.hook;
                h.id.strip_prefix("wf-")
                    .is_some_and(|id| Uuid::try_parse(id).is_ok())
                    && ids.insert(&h.id)
                    && names.insert((&h.project, &h.workflow, &h.name))
                    && h.path.is_none()
                    && h.revision > 0
                    && Uuid::try_parse(&h.project).is_ok()
                    && definition::identifier(&h.name)
                    && self
                        .definition(&h.workflow, Some(h.version))
                        .is_ok_and(|d| {
                            !d.requires_loop_review()
                                && match (&entry.watch, declared(d, &h.name)) {
                                    (None, Ok(None)) => {
                                        h.opened.is_none()
                                            && h.tracker.is_none()
                                            && h.error.is_none()
                                    }
                                    (Some(watch), Ok(Some(kind))) => {
                                        h.opened.as_deref() == Some(kind)
                                            && watch.valid()
                                            && h.tracker
                                                .as_deref()
                                                .is_none_or(|t| definition::label(t, 1024))
                                            && h.error
                                                .as_deref()
                                                .is_none_or(|e| definition::label(e, 2048))
                                    }
                                    _ => false,
                                }
                        })
                    && entry.token.0.len() == 64
                    && entry.token.0.bytes().all(|b| b.is_ascii_hexdigit())
                    && entry.recent.len() <= PER_MINUTE
            })
    }

    pub(super) fn expose_hooks(
        &self,
        id: Option<&str>,
        project: Option<&str>,
    ) -> Result<Box<Snapshot>, String> {
        policy_check()?;
        let mut snapshot = Box::new(Snapshot {
            enabled: self.enabled,
            ..Default::default()
        });
        snapshot.hooks = self
            .hooks
            .iter()
            .filter(|entry| project.is_none_or(|p| p == entry.hook.project))
            .filter(|entry| id.is_none_or(|k| k == entry.hook.id))
            .map(|entry| {
                let mut item = entry.hook.clone();
                item.path = entry
                    .watch
                    .is_none()
                    .then(|| HookPath(format!("/api/hooks/{}/{}", item.id, entry.token.0)));
                item
            })
            .collect();
        if id.is_some() && snapshot.hooks.is_empty() {
            return Err(STALE.into());
        }
        Ok(snapshot)
    }

    pub(super) fn create_hook(
        &mut self,
        engine: &Engine,
        workflow: String,
        version: Option<u32>,
        project: String,
        name: String,
    ) -> Result<(), String> {
        policy_check()?;
        if !self.enabled {
            return Err(DISABLED.into());
        }
        if self.hooks.len() >= LIMIT {
            return Err("Remove a webhook before creating another.".into());
        }
        if !definition::identifier(&name) {
            return Err(
                "Use 1–64 letters, numbers, underscores or hyphens for the webhook name.".into(),
            );
        }
        let definition = self.definition(&workflow, version)?;
        let opened = declared(definition, &name)?;
        if definition.requires_loop_review() {
            return Err("A webhook cannot approve agent or child calls in a payload loop.".into());
        }
        let version = definition.version;
        let project = engine.ready_workflow_project(project)?;
        // The owner approves the project the source names, and no other.
        if let Some(opening) = definition.opening(&name)
            && engine.ready_workflow_project(opening.project.clone())? != project
        {
            return Err(
                "This trigger reads another project. Turn it on in the project the workflow names."
                    .into(),
            );
        }
        if self.hooks.iter().any(|entry| {
            entry.hook.project == project
                && entry.hook.workflow == workflow
                && entry.hook.name == name
        }) {
            return Err(
                "This workflow already has a webhook with that name in this project.".into(),
            );
        }
        let hook = Hook {
            id: format!("wf-{}", Uuid::new_v4().simple()),
            name,
            project,
            workflow,
            version,
            revision: 1,
            paused: false,
            path: None,
            opened: opened.map(str::to_owned),
            tracker: None,
            error: None,
        };
        self.hooks.insert(
            0,
            Registration {
                hook,
                token: HookPath::new_token(),
                recent: Vec::new(),
                // Only what opens from now on starts a run.
                watch: opened.map(|_| Watch::new(Timestamp::now())),
            },
        );
        Ok(())
    }

    pub(super) fn change_hook(
        &mut self,
        engine: &Engine,
        id: &str,
        revision: u64,
        change: HookChange,
    ) -> Result<(), String> {
        let index = self
            .hooks
            .iter()
            .position(|entry| entry.hook.id == id && entry.hook.revision == revision)
            .ok_or(STALE)?;
        let entry = &mut self.hooks[index];
        match change {
            HookChange::Remove => {
                self.hooks.remove(index);
                return Ok(());
            }
            HookChange::Pause => entry.hook.paused = true,
            HookChange::Rotate => {
                policy_check()?;
                if entry.watch.is_some() {
                    return Err("Only a webhook has a secret path to rotate.".into());
                }
                entry.token = HookPath::new_token();
            }
            HookChange::Resume => {
                policy_check()?;
                if !self.enabled {
                    return Err(DISABLED.into());
                }
                engine.ready_workflow_project(entry.hook.project.clone())?;
                entry.hook.paused = false;
                if let Some(watch) = &mut entry.watch {
                    // A pause revokes the trigger. What opened meanwhile starts
                    // nothing. The watch keeps the approved tracker, or takes the
                    // one a move named, and the next look shows it again.
                    watch.restart(Timestamp::now());
                    entry.hook.tracker = None;
                    entry.hook.error = None;
                }
            }
        }
        entry.hook.revision = revision.checked_add(1).ok_or(STALE)?;
        Ok(())
    }
}

impl Engine {
    pub fn deliver_webhook(
        &self,
        project: &str,
        id: &str,
        token: &str,
        request: WebhookRequest,
    ) -> Result<String, WebhookError> {
        self.deliver_webhook_at(project, id, token, request, Timestamp::now())
    }

    pub(super) fn deliver_webhook_at(
        &self,
        project: &str,
        id: &str,
        token: &str,
        mut request: WebhookRequest,
        now: Timestamp,
    ) -> Result<String, WebhookError> {
        use WebhookError::*;
        policy_check().map_err(|_| Disabled)?;
        let mut registry = lock(self.workflow_store().map_err(|_| Unavailable)?);
        if registry.closed || lock(&self.0.lists).closed {
            return Err(Unavailable);
        }
        if registry
            .hook_project
            .as_deref()
            .is_some_and(|target| target != project)
        {
            return Err(Missing);
        }
        let book = &registry.book;
        let index = book
            .hooks
            .iter()
            .position(|entry| entry.hook.id == id && entry.hook.project == project)
            .ok_or(Missing)?;
        let entry = &book.hooks[index];
        if entry.hook.paused
            || entry.watch.is_some()
            || !bool::from(entry.token.0.as_bytes().ct_eq(token.as_bytes()))
        {
            return Err(Missing);
        }
        if !book.enabled {
            return Err(Disabled);
        }
        let def = book
            .definition(&entry.hook.workflow, Some(entry.hook.version))
            .map_err(|_| Unavailable)?;
        let declared = def.webhook_key(&entry.hook.name).map_err(|_| Unavailable)?;
        request.admit(declared);
        if !request.valid() {
            return Err(Invalid);
        }
        let key = request.key(id, declared);
        if let Some(run) = book
            .runs
            .iter()
            .find(|run| run.key.as_deref() == Some(&key))
        {
            return Ok(run.run_id.clone());
        }
        self.ready_workflow_project(project.to_owned())
            .map_err(|_| Unavailable)?;
        let now_ms = now.as_millisecond();
        let recent = |stamp: &&i64| now_ms.saturating_sub(**stamp) < 60_000;
        if entry.recent.iter().filter(recent).count() >= PER_MINUTE {
            return Err(RateLimited);
        }
        book.can_start().map_err(|_| Unavailable)?;
        let run = Entry::new(
            book,
            def,
            StartScope::Project(Some(project.to_owned())),
            Some(key),
            None,
            json!(request),
            now,
        )
        .map_err(|_| Invalid)?;
        let run_id = run.run_id.clone();
        let mut next = book.clone();
        next.hooks[index].recent.retain(|at| recent(&at));
        next.hooks[index].recent.push(now_ms);
        next.runs.insert(0, run);
        registry.commit(next, now, false).map_err(|_| Unavailable)?;
        Ok(run_id)
    }
}
