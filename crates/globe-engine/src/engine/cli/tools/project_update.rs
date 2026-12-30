use super::{
    DesktopAction, Model, Provider, Reply, ThreadHandle, Visibility, desktop, devices::Owner, lock,
    project_create, projects,
};
use crate::engine::{Engine, Space, serve};
use globe_core::readable::visible;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use serde_json::Value;
use std::{
    io,
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
use uuid::Uuid;

const REVIEW_TIME: Duration = Duration::from_secs(300);
const INACTIVE: &str =
    "Changing the project model requires a live, full-access local chat outside plan mode.";
const CHANGED: &str = "The project changed during review. Read the project again.";

#[derive(Serialize, Deserialize)]
#[serde(try_from = "Patch")]
pub struct ProjectUpdate(Patch);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Patch {
    #[serde(
        default,
        deserialize_with = "project_create::local",
        skip_serializing_if = "Option::is_none"
    )]
    environment_id: Option<projects::Environment>,
    project_id: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    title: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    default_model_selection: Option<Option<Selection>>,
}

// The CLI forwards the tool to the host. Only an explicit null resets the model.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

impl TryFrom<Patch> for ProjectUpdate {
    type Error = &'static str;

    fn try_from(patch: Patch) -> Result<Self, Self::Error> {
        if patch.project_id.trim().is_empty()
            || patch.title.is_none() && patch.default_model_selection.is_none()
        {
            return Err("Choose a project and supply a title or a default model.");
        }
        if patch.title.as_deref().is_some_and(|title| {
            title.trim().is_empty()
                || title.chars().count() > 120
                || title.chars().any(char::is_control)
                || visible(title) != title
        }) {
            return Err("Use a single-line project title of 1 to 120 characters.");
        }
        Ok(Self(patch))
    }
}

struct Selection(Model);

impl Serialize for Selection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        projects::selection(&self.0).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let mut fields = serde_json::Map::<String, Value>::deserialize(de)?;
        let provider = match fields.remove("instanceId").as_ref().and_then(Value::as_str) {
            Some("claudeAgent") => Provider::Claude,
            Some("codex") => Provider::Codex,
            _ => return Err(D::Error::custom("Select built-in Claude Code or Codex.")),
        };
        let Some(Value::String(id)) = fields.remove("model") else {
            return Err(D::Error::custom("Choose a model ID."));
        };
        let empty = match fields.remove("options") {
            None | Some(Value::Null) => true,
            Some(Value::Array(options)) => options.is_empty(),
            Some(Value::Object(options)) => options.is_empty(),
            _ => false,
        };
        if !empty || !fields.is_empty() || visible(&id) != id {
            return Err(D::Error::custom(
                "Only a provider instance and a visible model ID are supported.",
            ));
        }
        let model = Model {
            provider,
            id: (!id.eq_ignore_ascii_case("default")).then_some(id),
            backend: None,
        };
        model.validate().map_err(D::Error::custom)?;
        Ok(Self(model))
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub project: String,
    pub before: String,
    pub title: Option<String>,
    pub model: Option<ModelChange>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChange {
    pub id: Uuid,
    pub before: Model,
    pub after: Model,
}

// The desktop receives only the proposed edit. The host keeps the live
// caller and connection until the reviewed snapshot replaces the profile.
pub(in crate::engine) struct Pending {
    edit: Edit,
    owner: Owner,
    key: String,
    peer: UnixStream,
    started: Instant,
    committed: bool,
}

fn available(engine: &Engine, model: &Model) -> Result<(), String> {
    let catalog = engine.catalog();
    catalog.check_policy(model)?;
    if let Some(id) = &model.id
        && !catalog.groups().iter().any(|group| {
            group.provider == model.provider
                && group.backend.is_none()
                && (group.configured.as_ref() == Some(id)
                    || group.entries.iter().any(|entry| entry.id == *id))
        })
    {
        return Err("Choose a listed model from orchestrator_capabilities or use default.".into());
    }
    Ok(())
}

impl Edit {
    pub(in crate::engine) fn commit_if_current<T>(
        &self,
        engine: &Engine,
        spaces: &[Space],
        bytes: &[u8],
        commit: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let inactive = || io::Error::other(INACTIVE);
        let mut slot = lock(&engine.0.profile_saves.project_update);
        let pending = slot
            .as_mut()
            .filter(|p| !p.committed && p.edit == *self)
            .ok_or_else(inactive)?;
        let change = self.model.as_ref().ok_or_else(inactive)?;
        let title = self.title.as_ref().unwrap_or(&self.before);
        let index = spaces
            .iter()
            .position(|s| s.id() == self.project)
            .ok_or_else(inactive)?;
        let next = &spaces[index];
        let saved: Value = serde_json::from_slice(bytes)?;
        let project = &saved["projects"][index];
        if next.model != change.after
            || next.name != *title
            || project["root"] != serde_json::to_value(&next.root)?
            || project["profile"]["model"] != serde_json::to_value(&change.after)?
            || self
                .title
                .as_ref()
                .is_some_and(|title| project["profile"]["name"] != *title)
            || !engine.spaces().iter().any(|s| {
                s.id() == self.project && s.name == self.before && s.model == change.before
            })
        {
            return Err(io::Error::other(CHANGED));
        }
        available(engine, &change.after).map_err(io::Error::other)?;
        let parent = engine.thread(&pending.owner.thread).ok_or_else(inactive)?;
        parent
            .read_open(|thread| {
                if pending.started.elapsed() >= REVIEW_TIME
                    || !serve::there(&pending.peer)
                    || !thread.permits_tools(&pending.key)
                    || thread.record().visibility == Visibility::Archived
                    || project_create::owner(&parent, thread).as_ref() != Ok(&pending.owner)
                    || !engine.service_ready(&self.project)
                {
                    return Err(inactive());
                }
                let result = commit()?;
                pending.committed = true;
                Ok(result)
            })
            .ok_or_else(inactive)?
    }
}

impl ProjectUpdate {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let patch = self.0;
        let current = || projects::project(parent, key, Some(&patch.project_id));
        let space = current()?;
        let title = patch
            .title
            .map(|s| s.trim().to_owned())
            .filter(|s| *s != space.name);
        let model = patch
            .default_model_selection
            .map(|choice| choice.map(|selection| selection.0).unwrap_or_default())
            .filter(|m| title.is_some() || *m != space.model)
            .map(|after| ModelChange {
                id: Uuid::new_v4(),
                before: space.model.clone(),
                after,
            });
        if title.is_none() && model.is_none() {
            return Ok(projects::detail(&space));
        }
        let edit = Edit {
            project: space.id(),
            before: space.name,
            title,
            model,
        };
        let engine = &parent.engine;
        let slot = &engine.0.profile_saves.project_update;
        if let Some(change) = &edit.model {
            let peer = peer.filter(|p| serve::there(p)).ok_or(INACTIVE)?;
            let owner = project_create::caller(parent).map_err(|_| INACTIVE)?;
            if owner.project != edit.project || !engine.service_ready(&edit.project) {
                return Err(INACTIVE.into());
            }
            available(engine, &change.after)?;
            let mut pending = lock(slot);
            if pending.is_some() {
                return Err("Finish the pending model review first.".into());
            }
            *pending = Some(Pending {
                edit: edit.clone(),
                owner,
                key: key.to_owned(),
                peer: peer.try_clone().map_err(|_| INACTIVE)?,
                started: Instant::now(),
                committed: false,
            });
        }
        let answer = desktop::private(
            parent,
            key,
            peer,
            DesktopAction::ProjectUpdate(Box::new(edit.clone())),
            REVIEW_TIME,
        );
        let committed = edit.model.is_none() || lock(slot).take().is_some_and(|p| p.committed);
        if !matches!(answer?, Reply::Tool(value) if value["approved"] == true) || !committed {
            return Err("The project update was not approved and saved.".into());
        }
        let updated = current()?;
        if updated.name != edit.title.unwrap_or(edit.before)
            || edit
                .model
                .is_some_and(|change| updated.model != change.after)
        {
            return Err(CHANGED.into());
        }
        Ok(projects::detail(&updated))
    }
}
