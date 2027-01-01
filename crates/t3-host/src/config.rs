//! This service only exposes capabilities its local engine implements.
use crate::{
    Access, Fault, Shared,
    auth::{Method, Session},
    files, ids,
};
use globe_engine::{
    accounts::Provider,
    engine::{Space, cli::environment::platform},
    models::{Catalog, LocalAgent},
};
use serde_json::{Value, json};

fn provider(kind: Provider, catalog: &Catalog, installed: bool) -> Value {
    let instance = ids::instance(kind);
    let mut models = vec![json!({
        "slug":"default","name":format!("{} default",kind.name()),"isCustom":false,"isDefault":true,"capabilities":{}
    })];
    for group in catalog
        .groups()
        .iter()
        .filter(|g| g.provider == kind && g.backend.is_none())
    {
        for model in &group.entries {
            if model.id != "default" && !model.name.trim().is_empty() {
                models.push(json!({
                    "slug":model.id, "name":model.name, "isCustom":false, "isLegacy":model.older, "capabilities":{}
                }));
            }
        }
    }
    json!({
        "instanceId":instance,"driver":instance,"displayName":kind.name(),"enabled":installed,
        "installed":installed,"version":null,"status":if installed {"ready"} else {"disabled"},
        "auth":{"status":"unknown"}, "supportedRuntimeModes":["approval-required"],
        "setup":{"canAuthenticate":false,"canInstall":false},
        "supportsConversationRollback":false, "supportsTextGeneration":false,
        "models":models
    })
}

fn acp_provider(environment: &str, space: &Space, agent: &LocalAgent) -> Value {
    let installed = agent.installed(&space.root);
    let models = if agent.models().is_empty() {
        vec![
            json!({"slug":"default", "name":"Agent default", "isCustom":false, "isDefault":true, "capabilities":{}}),
        ]
    } else {
        agent.models().iter().filter(|id| !agent.hidden().contains(id)).enumerate().map(|(i, id)| {
            json!({"slug":id, "name":id, "isCustom":false, "isDefault":i == 0, "capabilities":{}})
        }).collect()
    };
    let mut entry = json!({
        "instanceId":ids::agent_instance(environment, &agent.id()), "driver":"acpRegistry",
        "displayName":agent.name(), "enabled":true, "installed":installed, "version":null,
        "status":if installed {"ready"} else {"error"},
        "availability":if installed {"available"} else {"unavailable"},
        "auth":{"status":"unknown"}, "supportedRuntimeModes":["approval-required"],
        "showInteractionModeToggle":installed && agent.supports_plan(), "supportsConversationRollback":false,
        "supportsMessageAttachments":installed && agent.uses_acp(),
        "supportsTextGeneration":false, "setup":{"canAuthenticate":false,"canInstall":false},
        "models":models
    });
    if !installed {
        let message = "The host cannot run this agent. Check its executable in host settings.";
        entry["message"] = json!(message);
        entry["unavailableReason"] = json!(message);
    }
    entry
}

pub(crate) fn now() -> String {
    format!("{:.3}", jiff::Timestamp::now())
}

// Only public model entries participate in change detection. A fresh
// checkedAt by itself must not wake every connected client.
#[derive(PartialEq)]
pub(crate) struct Providers(Vec<Value>);

impl Providers {
    pub(crate) fn checked(&self) -> Vec<Value> {
        let mut providers = self.0.clone();
        let stamp = now();
        for provider in &mut providers {
            provider["checkedAt"] = json!(stamp);
        }
        providers
    }
}

impl Shared {
    pub(super) fn cookie_name(&self) -> String {
        // Cookies are shared across ports. Keep simultaneous listeners independent.
        match &self.public_origin {
            Some(origin) => {
                let port = url::Url::parse(origin)
                    .ok()
                    .and_then(|url| url.port())
                    .unwrap_or(443);
                format!("__Host-orbit_direct_{port}")
            }
            None => format!("orbit_direct_{}", self.port),
        }
    }

    pub(super) fn auth_descriptor(&self) -> Value {
        let (policy, methods, cookie) = if self.web.is_some() {
            let policy = if self.public_origin.is_some() {
                "remote-reachable"
            } else {
                "loopback-browser"
            };
            (
                policy,
                json!([Method::Browser, Method::Bearer]),
                self.cookie_name(),
            )
        } else {
            (
                "desktop-managed-local",
                json!([Method::Bearer]),
                "orbit_direct".to_owned(),
            )
        };
        json!({
            "policy":policy,
            "bootstrapMethods":["one-time-token"],
            "serverUpdateScope":"environment:maintain","explicitPermissions":true,
            "sessionMethods":methods,
            "sessionCookieName":cookie
        })
    }

    pub(crate) fn settings(&self) -> Value {
        json!({"defaultRuntimeMode":"approval-required", "newWorktreesStartFromOrigin":false,
            "threadGroupsEnabled":self.engine.thread_groups_enabled()})
    }

    pub(crate) fn descriptor(&self) -> Value {
        let (os, arch) = platform();
        json!({
            "environmentId":self.environment,"label":self.label.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner).as_str(),
            "platform":{"os":os,"arch":arch},"serverVersion":env!("CARGO_PKG_VERSION"),
            "orchestrationProtocolVersion":2,
            "capabilities":{"repositoryIdentity":false,"attachmentUploads":self.access.operate,
                "questionAttachments":self.access.operate,
                "threadPinning":self.access.operate,"threadVisitedTracking":self.access.operate,
                "threadGroups":self.access.operate,"threadSnooze":self.access.operate,
                "vcsBranchStatus":self.access.read_files() || self.access.git_write,
                "agentActivityPublishing":false,"wsAckWindow":1}
        })
    }

    pub(crate) fn providers(&self) -> Providers {
        let catalog = if self.access.operate {
            self.engine.models()
        } else {
            Catalog::loading()
        };
        let mut entries = [Provider::Claude, Provider::Codex]
            .map(|kind| {
                provider(
                    kind,
                    &catalog,
                    self.access.operate && kind.program().is_some(),
                )
            })
            .to_vec();
        if self.access.operate
            && let Some(space) = self.space()
        {
            entries.extend(
                catalog
                    .shared_agents()
                    .map(|a| acp_provider(&self.environment, &space, a)),
            );
        }
        Providers(entries)
    }

    fn public_checkout(&self, space: &Space, cwd: &str) -> bool {
        files::select(&self.engine, space, cwd, &Default::default()).is_ok()
    }

    pub(crate) fn runtime_limits(&self, space: &Space, payload: &Value) -> Value {
        let usable = self.access.operate
            && match payload["instanceId"].as_str() {
                Some("claudeAgent" | "codex") => true,
                Some(id) if id.starts_with("orbitAcp-") => {
                    self.engine.models().shared_agents().any(|agent| {
                        ids::agent_instance(&self.environment, &agent.id()) == id
                            && agent.installed(&space.root)
                    })
                }
                _ => false,
            }
            && payload["cwd"]
                .as_str()
                .is_some_and(|cwd| self.public_checkout(space, cwd));
        let mut limits = vec![
            json!({"mode":"auto-accept-edits","reason":"settings"}),
            json!({"mode":"auto","reason":"settings"}),
            json!({"mode":"full-access","reason":"settings"}),
        ];
        if !usable {
            limits.push(json!({"mode":"approval-required","reason":"settings"}));
        }
        json!({"limits":limits})
    }

    pub(crate) fn refresh_providers(&self, space: &Space, payload: &Value) -> Result<Value, Fault> {
        if ["reloadSecrets", "limitsOnly", "refreshModels"]
            .iter()
            .any(|key| payload[*key] == true)
        {
            return Err(Fault::Unsupported);
        }
        let requested = payload
            .get("instanceId")
            .map(|v| v.as_str().ok_or(Fault::Invalid))
            .transpose()?;
        let cwd = payload
            .get("cwd")
            .map(|v| v.as_str().ok_or(Fault::Invalid))
            .transpose()?;
        if cwd.is_some_and(|cwd| !self.public_checkout(space, cwd)) {
            return Err(Fault::Missing);
        }
        let mut providers: Vec<_> = self
            .providers()
            .checked()
            .into_iter()
            .filter(|p| requested.is_none_or(|instance| p["instanceId"] == instance))
            .collect();
        if providers.is_empty() {
            return Err(Fault::Missing);
        }
        if let (Some(_), Some(cwd)) = (requested, cwd) {
            // Direct sessions expose no local slash commands or personal skills.
            for provider in &mut providers {
                provider["workspaceSnapshots"] = json!([{
                    "cwd":cwd, "checkedAt":provider["checkedAt"], "slashCommands":[], "skills":[]
                }]);
            }
        } else if payload["omitProviders"] == true {
            providers.clear();
        }
        Ok(json!({"providers":providers}))
    }

    pub(crate) fn lifecycle(&self, space: &Space) -> Vec<Value> {
        let project = crate::projection::project(space);
        vec![
            json!({"version":1,"sequence":1,"type":"welcome","payload":{
                "environment":self.descriptor(),"cwd":project["workspaceRoot"],
                "projectName":project["title"],"bootstrapStatus":"complete",
                "bootstrapProjectId":space.id(),"bootstrapProjectCreated":false
            }}),
            json!({"version":1,"sequence":2,"type":"ready","payload":{
                "environment":self.descriptor(),"at":format!("{:.3}",self.started)
            }}),
        ]
    }

    pub(crate) fn config(&self, space: &Space, providers: &Providers) -> Value {
        json!({
            "environment":self.descriptor(), "auth":self.auth_descriptor(),
            "cwd":space.root.to_string_lossy(),
            "keybindingsConfigPath":"Globe ADE", "keybindings":[], "issues":[],
            "providers":providers.checked(),"availableEditors":[],"serverTime":now(),
            "observability":{
                "logsDirectoryPath":"Globe ADE","localTracingEnabled":false,
                "otlpTracesEnabled":false,"otlpMetricsEnabled":false,"otlpLogsEnabled":false
            },
            "settings":self.settings(), "shellResumeCompletionMarker":true,"threadResumeCompletionMarker":true,
            "threadSnapshotPagination":true, "threadLinkMetadata":true
        })
    }
}

impl Access {
    pub(super) fn grants(self, method: Method) -> Value {
        let permissions = self.permissions();
        let legacy: Vec<_> = permissions
            .iter()
            .copied()
            .filter(|p| {
                matches!(
                    *p,
                    "orchestration:read" | "orchestration:operate" | "terminal:operate"
                )
            })
            .collect();
        json!({
            "authenticated":true, "sessionMethod":method,
            "scopes":legacy, "permissions":permissions
        })
    }
}

impl Session {
    pub(super) fn grants(self, shared: &Shared) -> Value {
        let mut grants = self.access.grants(self.method);
        grants["auth"] = shared.auth_descriptor();
        grants["sessionId"] = json!(self.id.to_string());
        if let Some(expiry) = self.expiry {
            grants["expiresAt"] = json!(format!("{:.3}", expiry.at));
        }
        grants
    }
}
