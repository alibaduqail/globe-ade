//! User-owned stdio provider instances. A project file or a model identifier
//! must never determine which executable starts.
use super::{Catalog, Entry, Group, Model, Provider, State};
use globe_core::runtime::{InteractionMode, acp::AcpModels};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    disabled: bool,
    /// Part of the identity, so existing sessions never move to other folders.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    private_config: bool,
    /// Saved IDs that the picker leaves out. Threads that name one still run it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hidden: Vec<String>,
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
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    private_config: bool,
    #[serde(default)]
    hidden: Vec<String>,
}

impl TryFrom<Stored> for LocalAgent {
    type Error = String;

    fn try_from(value: Stored) -> Result<Self, Self::Error> {
        let mut agent = Self::new(value.name, value.executable, value.arguments, value.models)?
            .with_private_config(value.private_config)?;
        agent.set_plan_support(value.plan);
        agent.set_enabled(!value.disabled);
        agent.set_shared(value.shared);
        agent.set_hidden(value.hidden);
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
            disabled: false,
            private_config: false,
            hidden: Vec::new(),
        })
    }

    /// Gives a new agent its own XDG folders, and so a different identity.
    /// Pi and OpenCode 2 don't speak ACP and keep their own folders.
    pub fn with_private_config(mut self, private: bool) -> Result<Self, String> {
        if private && !self.uses_acp() {
            return Err("Private configuration works only with ACP agents.".into());
        }
        self.private_config = private;
        Ok(self)
    }

    pub fn private_config(&self) -> bool {
        self.private_config
    }

    /// The folder whose `config`, `data`, `state` and `cache` become this
    /// agent's XDG folders, under the Globe profile. Checks, sign-in and
    /// launches all use it, so each private agent keeps one sign-in.
    pub fn config_home(&self, profile: Option<&Path>) -> Result<Option<PathBuf>, String> {
        if !self.private_config {
            return Ok(None);
        }
        let profile = profile
            .ok_or("Globe needs its profile folder to run an agent with private configuration.")?;
        Ok(Some(profile.join("agents").join(self.id())))
    }

    pub fn enabled(&self) -> bool {
        !self.disabled
    }

    /// An agent that is off keeps its settings and threads, starts no process
    /// and stops being shared. Turning it on again never shares it again.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.disabled = !enabled;
        self.shared &= enabled;
    }

    pub fn hidden(&self) -> &[String] {
        &self.hidden
    }

    /// The first saved ID starts threads that name no model, so it stays shown.
    pub fn set_hidden(&mut self, mut hidden: Vec<String>) {
        let mut seen = HashSet::new();
        hidden.retain(|id| self.models.iter().skip(1).any(|m| m == id) && seen.insert(id.clone()));
        self.hidden = hidden;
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
        self.shared = shared && self.enabled();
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
        if self.private_config {
            // No name or argument holds a control character, so none ends like this.
            key.extend_from_slice(b"\0\x01private");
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
            .filter(|id| !self.hidden.contains(id))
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
            .filter(|agent| agent.enabled() && agent.check_policy().is_ok())
            .map(LocalAgent::group)
            .collect();
        self.local_agents = agents;
        self.accept(Provider::Acp, Ok(groups));
    }

    /// The agent a launch may start. One that is off has none.
    pub(crate) fn command_for(&self, model: &Model) -> Option<&LocalAgent> {
        self.saved_agent(model).filter(|agent| agent.enabled())
    }

    fn saved_agent(&self, model: &Model) -> Option<&LocalAgent> {
        if model.provider != Provider::Acp {
            return None;
        }
        let id = model.backend.as_deref()?;
        self.local_agents.iter().find(|agent| agent.id() == id)
    }

    /// Names an agent that is saved but turned off, for a thread that uses it.
    pub(crate) fn turned_off(&self, model: &Model) -> Option<&str> {
        self.saved_agent(model)
            .filter(|agent| !agent.enabled())
            .map(LocalAgent::name)
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, LocalAgent, Model, Provider};
    use std::path::Path;

    fn work() -> LocalAgent {
        LocalAgent::new(
            "Shell assistant".into(),
            "/opt/bin/example".into(),
            vec!["acp".into(), "--profile=A".into()],
            vec!["first".into(), "second".into(), "third".into()],
        )
        .unwrap()
    }

    fn picker(catalog: &Catalog, agent: &LocalAgent) -> Option<Vec<String>> {
        let group = catalog
            .groups()
            .iter()
            .find(|g| g.backend.as_deref() == Some(&agent.id()))?;
        Some(group.entries.iter().map(|e| e.id.clone()).collect())
    }

    #[test]
    fn an_old_agent_loads_unchanged_and_keeps_its_identity() {
        let old = serde_json::json!({
            "name": "Shell assistant",
            "executable": "/opt/bin/example",
            "arguments": ["acp", "--profile=A"],
            "models": ["first", "second", "third"],
            "shared": true
        });
        let agent: LocalAgent = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(&agent).unwrap(), old);
        assert_eq!(agent.id(), "bba4f61e-cd8b-5d2b-97dd-d0f4a848310d");
        assert!(agent.enabled() && !agent.private_config() && agent.hidden().is_empty());
        assert_eq!(agent.config_home(None), Ok(None));
    }

    #[test]
    fn an_agent_that_is_off_keeps_its_settings_and_never_launches_or_shares() {
        let mut agent = work();
        agent.set_plan_support(true);
        agent.set_shared(true);
        let identity = agent.id();
        let model = Model {
            provider: Provider::Acp,
            id: Some("second".into()),
            backend: Some(identity.clone()),
        };
        agent.set_enabled(false);
        assert_eq!(agent.id(), identity);
        assert!(!agent.shared());
        agent.set_shared(true);
        assert!(!agent.shared(), "an agent that is off can't be shared");
        let saved = serde_json::to_value(&agent).unwrap();
        assert_eq!(saved["disabled"], true);
        assert!(saved.get("shared").is_none());
        let loaded: LocalAgent = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded, agent);
        assert_eq!(loaded.models(), ["first", "second", "third"]);
        assert!(loaded.supports_plan());

        let mut catalog = Catalog::loading();
        catalog.set_local_agents(vec![agent.clone()]);
        assert_eq!(catalog.local_agents(), std::slice::from_ref(&agent));
        assert!(picker(&catalog, &agent).is_none());
        assert!(catalog.command_for(&model).is_none());
        assert!(catalog.shared_agents().next().is_none());
        assert!(agent.shared_model("second").is_none());
        assert_eq!(catalog.turned_off(&model), Some("Shell assistant"));
        assert_eq!(catalog.name(&model), "Shell assistant · turned off");
        let mut copy = catalog.clone();
        copy.set_local_agents(vec![]);
        assert_eq!(copy.name(&model), "Unavailable ACP agent");

        agent.set_enabled(true);
        assert!(!agent.shared(), "turning it on never shares it again");
        catalog.set_local_agents(vec![agent.clone()]);
        assert_eq!(catalog.command_for(&model), Some(&agent));
        assert_eq!(catalog.turned_off(&model), None);
        assert_eq!(serde_json::to_value(&agent).unwrap().get("disabled"), None);
    }

    #[test]
    fn private_folders_are_a_new_identity_for_acp_agents_only() {
        let plain = work();
        let private = work().with_private_config(true).unwrap();
        assert_eq!(private.id(), "65bf59e3-8724-52b6-8e23-5b3d4355ba17");
        assert_ne!(private.id(), plain.id());
        let profile = Path::new("/profile");
        assert_eq!(plain.config_home(Some(profile)), Ok(None));
        assert_eq!(
            private.config_home(Some(profile)),
            Ok(Some(profile.join("agents").join(private.id())))
        );
        assert!(private.config_home(None).is_err());
        let saved = serde_json::to_value(&private).unwrap();
        assert_eq!(saved["private_config"], true);
        let loaded: LocalAgent = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(loaded.id(), private.id());

        let pi = || {
            LocalAgent::new(
                "Pi".into(),
                "/opt/bin/pi".into(),
                globe_core::runtime::PI_RPC_ARGS
                    .iter()
                    .map(|a| (*a).to_owned())
                    .collect(),
                vec![],
            )
            .unwrap()
        };
        let opencode = LocalAgent::new(
            "OpenCode".into(),
            "/opt/bin/opencode".into(),
            globe_core::runtime::opencode::ARGUMENTS
                .iter()
                .map(|a| (*a).to_owned())
                .collect(),
            vec![],
        )
        .unwrap();
        assert!(pi().with_private_config(true).is_err());
        assert!(opencode.with_private_config(true).is_err());
        let mut stored = serde_json::to_value(pi()).unwrap();
        stored["private_config"] = true.into();
        assert!(serde_json::from_value::<LocalAgent>(stored).is_err());
    }

    #[test]
    fn a_hidden_model_leaves_the_picker_but_still_runs_its_threads() {
        let mut agent = work();
        agent.set_hidden(vec![
            "first".into(),
            "third".into(),
            "third".into(),
            "unknown".into(),
        ]);
        assert_eq!(
            agent.hidden(),
            ["third"],
            "the first model and unknown IDs stay shown"
        );
        agent.set_shared(true);
        let mut catalog = Catalog::loading();
        catalog.set_local_agents(vec![agent.clone()]);
        assert_eq!(picker(&catalog, &agent).unwrap(), ["first", "second"]);
        let hidden = Model {
            provider: Provider::Acp,
            id: Some("third".into()),
            backend: Some(agent.id()),
        };
        assert_eq!(catalog.command_for(&hidden), Some(&agent));
        assert_eq!(agent.shared_model("third"), Some(hidden.clone()));
        assert_eq!(catalog.name(&hidden), "Shell assistant · third");
        let loaded: LocalAgent =
            serde_json::from_value(serde_json::to_value(&agent).unwrap()).unwrap();
        assert_eq!(loaded, agent);
    }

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
