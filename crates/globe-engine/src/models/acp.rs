//! User-owned stdio provider instances. A project file or a model identifier
//! must never determine which executable starts.
use super::{Catalog, Entry, Group, Model, Provider, State};
use globe_core::runtime::{InteractionMode, acp::AcpModels};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, os::unix::fs::PermissionsExt, path::PathBuf};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Stored")]
pub struct LocalAgent {
    name: String,
    executable: PathBuf,
    arguments: Vec<String>,
    models: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    plan: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    shared: bool,
}

#[derive(Deserialize)]
struct Stored {
    name: String,
    executable: PathBuf,
    #[serde(default)]
    arguments: Vec<String>,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    plan: bool,
    #[serde(default)]
    shared: bool,
}

impl TryFrom<Stored> for LocalAgent {
    type Error = String;

    fn try_from(value: Stored) -> Result<Self, Self::Error> {
        let mut agent = Self::new(value.name, value.executable, value.arguments, value.models)?;
        agent.set_plan_support(value.plan);
        agent.set_shared(value.shared);
        Ok(agent)
    }
}

impl LocalAgent {
    pub fn new(
        name: String,
        executable: PathBuf,
        arguments: Vec<String>,
        models: Vec<String>,
    ) -> Result<Self, String> {
        let name = name.trim().to_string();
        if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
            return Err("Choose a short display name.".into());
        }
        if !executable.is_absolute()
            || !executable
                .to_str()
                .is_some_and(|p| p.len() <= 4096 && !p.chars().any(char::is_control))
        {
            return Err("Choose an absolute path to the executable.".into());
        }
        if arguments.len() > 64
            || arguments
                .iter()
                .any(|arg| arg.len() > 4096 || arg.chars().any(char::is_control))
        {
            return Err("Use one literal argument per line, up to 64 arguments.".into());
        }
        let mut seen = HashSet::new();
        if models.len() > AcpModels::LIMIT
            || models
                .iter()
                .any(|m| !AcpModels::valid_id(m) || !seen.insert(m))
        {
            return Err(
                "Use up to 100 distinct model IDs, one per line and without spaces.".into(),
            );
        }
        Ok(Self {
            name,
            executable,
            arguments,
            models,
            plan: false,
            shared: false,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn executable(&self) -> &std::path::Path {
        &self.executable
    }
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    pub(crate) fn native_opencode(&self) -> bool {
        globe_core::runtime::opencode::selected(&self.executable, &self.arguments)
    }

    pub fn uses_acp(&self) -> bool {
        self.arguments() != globe_core::runtime::PI_RPC_ARGS && !self.native_opencode()
    }

    pub(crate) fn supports_restart(&self) -> bool {
        // Cancelling a Copilot prompt stops its background agents. The desktop
        // resolves npm's copilot symlink before saving the command.
        let name = self.executable.file_name().and_then(|name| name.to_str());
        let copilot = name.is_some_and(|name| {
            ["copilot", "copilot.exe", "copilot.cmd"]
                .iter()
                .any(|candidate| name.eq_ignore_ascii_case(candidate))
        }) || self
            .executable
            .ancestors()
            .any(|dir| dir.ends_with("@github/copilot"));
        self.uses_acp() && !copilot
    }

    // Discovery controls the picker. The session must negotiate the mode again.
    pub fn supports_plan(&self) -> bool {
        self.plan
            && globe_core::runtime::acp::can_negotiate_plan(self.executable(), self.arguments())
    }

    pub fn set_plan_support(&mut self, offered: bool) {
        self.plan = offered;
    }

    pub fn check_policy(&self) -> Result<(), String> {
        globe_core::policy::current().acp(&self.executable, &self.arguments)
    }

    pub fn models(&self) -> &[String] {
        &self.models
    }

    pub fn shared(&self) -> bool {
        self.shared
    }

    pub fn set_shared(&mut self, shared: bool) {
        self.shared = shared;
    }

    fn published(&self) -> bool {
        self.shared()
            && globe_core::policy::current().allows(globe_core::policy::Capability::Remote)
            && self.check_policy().is_ok()
    }

    pub fn installed(&self, project: &std::path::Path) -> bool {
        globe_core::login_shell::outside_projects(&self.executable, project)
            && self.executable.metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
    }

    pub fn shared_model(&self, slug: &str) -> Option<Model> {
        if !self.published() {
            return None;
        }
        let id = if self.models.is_empty() && slug == "default" {
            None
        } else {
            Some(self.models.iter().find(|m| *m == slug)?.clone())
        };
        let model = Model {
            provider: Provider::Acp,
            backend: Some(self.id()),
            id,
        };
        model.validate().ok()?;
        Some(model)
    }

    /// A session and a queued prompt belong to one exact program and argument
    /// list. Changing a configuration must not retarget an existing model.
    pub fn id(&self) -> String {
        let mut key = self.executable.as_os_str().as_encoded_bytes().to_vec();
        for field in std::iter::once(&self.name).chain(&self.arguments) {
            key.push(0);
            key.extend_from_slice(field.as_bytes());
        }
        Uuid::new_v5(&Uuid::NAMESPACE_URL, &key).to_string()
    }

    fn group(&self) -> Group {
        let mut group = Group::new(Provider::Acp, State::Ready);
        group.backend = Some(self.id());
        group.name = self.name.clone();
        group.configured = self.models.first().cloned();
        let choices = if self.models.is_empty() {
            &[String::new()][..]
        } else {
            &self.models
        };
        group.entries = choices
            .iter()
            .map(|id| Entry {
                id: id.clone(),
                name: if id.is_empty() {
                    self.name.clone()
                } else {
                    id.clone()
                },
                efforts: vec![],
                level: None,
                resolved: id.clone(),
                older: false,
            })
            .collect();
        group
    }
}

impl Catalog {
    pub fn local_agents(&self) -> &[LocalAgent] {
        &self.local_agents
    }

    pub fn shared_agents(&self) -> impl Iterator<Item = &LocalAgent> {
        self.local_agents.iter().filter(|agent| agent.published())
    }

    pub fn shared_acp(&self, model: &Model) -> bool {
        self.shared_acp_for(model, InteractionMode::Default)
    }

    pub fn shared_acp_for(&self, model: &Model, interaction: InteractionMode) -> bool {
        self.command_for(model)
            .filter(|agent| interaction == InteractionMode::Default || agent.supports_plan())
            .and_then(|agent| agent.shared_model(model.id.as_deref().unwrap_or("default")))
            .as_ref()
            == Some(model)
    }

    pub fn set_local_agents(&mut self, agents: Vec<LocalAgent>) {
        let groups = agents
            .iter()
            .filter(|agent| agent.check_policy().is_ok())
            .map(LocalAgent::group)
            .collect();
        self.local_agents = agents;
        self.accept(Provider::Acp, Ok(groups));
    }

    pub(crate) fn command_for(&self, model: &Model) -> Option<&LocalAgent> {
        if model.provider != Provider::Acp {
            return None;
        }
        let id = model.backend.as_deref()?;
        self.local_agents.iter().find(|agent| agent.id() == id)
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, LocalAgent, Provider};

    #[test]
    fn model_ids_cannot_select_programs_and_a_changed_command_cannot_resume() {
        let agent = |args| {
            LocalAgent::new(
                "Shell assistant".into(),
                "/opt/bin/example".into(),
                args,
                vec![],
            )
            .unwrap()
        };
        let mut catalog = Catalog::loading();
        let mut first = agent(vec!["acp".into(), "--profile=A".into()]);
        let old = serde_json::to_value(&first).unwrap();
        assert!(old.get("plan").is_none());
        assert!(
            !serde_json::from_value::<LocalAgent>(old)
                .unwrap()
                .supports_plan()
        );
        let identity = first.id();
        first.set_plan_support(true);
        assert_eq!(first.id(), identity);
        let other = agent(vec!["acp".into(), "--profile=B".into()]);
        assert_ne!(first.id(), other.id());
        catalog.set_local_agents(vec![first.clone()]);
        let group = catalog
            .groups()
            .iter()
            .find(|g| g.provider == Provider::Acp)
            .unwrap();
        let model = group.model("");
        assert!(model.id.is_none());
        assert_eq!(catalog.command_for(&model), Some(&first));
        let copy: Catalog = serde_json::from_slice(&serde_json::to_vec(&catalog).unwrap()).unwrap();
        assert_eq!(copy.command_for(&model), Some(&first));
        assert!(copy.command_for(&model).unwrap().supports_plan());
        catalog.set_local_agents(vec![other]);
        assert!(catalog.command_for(&model).is_none());
        assert!(LocalAgent::new("Untrusted".into(), "./agent".into(), vec![], vec![]).is_err());
    }
}
