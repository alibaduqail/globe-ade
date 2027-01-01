//! Stable public identifiers do not expose provider session IDs. A client
//! may select an installed CLI's default or a published catalog entry only.
use crate::Fault;
use globe_core::session::{Ask, Request};
pub(crate) use globe_engine::thread::questions::{question, request, run, run_at};
use globe_engine::{
    accounts::Provider,
    models::{Catalog, Model},
};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) fn permission(run: &str, id: &globe_core::session::RequestId, opened_at: u64) -> String {
    request(&format!("{run}:permission:{opened_at}"), id)
}

pub(crate) fn live_request(run: &str, opened: &Request) -> String {
    match &opened.ask {
        Ask::Question { .. } => question(run, &opened.id, opened.opened_at),
        Ask::Permission { .. } => permission(run, &opened.id, opened.opened_at),
    }
}

pub(crate) fn message(thread: &str, turn: usize, role: &str, part: usize) -> String {
    format!("orbit:{thread}:message:{turn}:{role}:{part}")
}

pub(crate) fn instance(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "claudeAgent",
        Provider::Codex => "codex",
        Provider::Acp => "orbitExternal",
    }
}

pub(crate) fn agent_instance(environment: &str, backend: &str) -> String {
    let id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("{environment}:acp:{backend}").as_bytes(),
    );
    format!("orbitAcp-{id}")
}

pub(crate) fn model(model: &Model) -> Value {
    let external = model.provider == Provider::Acp || model.backend.is_some();
    if external {
        return json!({"instanceId":"orbitExternal","model":"external"});
    }
    json!({"instanceId":instance(model.provider), "model":model.id.as_deref().unwrap_or("default")})
}

pub(crate) fn published(choice: &Model, shared: Option<&crate::Shared>) -> Value {
    if let Some(shared) = shared
        && shared.access.operate
        && choice.provider == Provider::Acp
        && let Some(backend) = choice.backend.as_deref()
        && shared.engine.shared_acp(choice)
    {
        return json!({"instanceId":agent_instance(&shared.environment, backend),
            "model":choice.id.as_deref().unwrap_or("default")});
    }
    model(choice)
}

pub(crate) fn selection(
    catalog: &Catalog,
    value: &Value,
    environment: &str,
    project: &std::path::Path,
) -> Result<Model, Fault> {
    let fields = value.as_object().ok_or(Fault::Invalid)?;
    for (key, value) in fields {
        match (key.as_str(), value) {
            ("instanceId" | "model", _) => {}
            ("options", Value::Array(options)) if options.is_empty() => {}
            ("options", Value::Object(options)) if options.is_empty() => {}
            _ => return Err(Fault::Unsupported),
        }
    }
    let slug = value["model"].as_str().ok_or(Fault::Invalid)?;
    let provider = match value["instanceId"].as_str() {
        Some("codex") => Provider::Codex,
        Some("claudeAgent") => Provider::Claude,
        Some(instance) if instance.starts_with("orbitAcp-") => {
            return catalog
                .shared_agents()
                .find(|agent| agent_instance(environment, &agent.id()) == instance)
                .filter(|agent| agent.installed(project))
                .and_then(|agent| agent.shared_model(slug))
                .ok_or(Fault::Unsupported);
        }
        _ => return Err(Fault::Unsupported),
    };
    let id = (slug != "default").then(|| slug.to_owned());
    let choice = Model {
        provider,
        id,
        backend: None,
    };
    choice.validate().map_err(|_| Fault::Invalid)?;
    if choice.id.is_some()
        && !catalog.groups().iter().any(|group| {
            group.provider == provider
                && group.backend.is_none()
                && group.entries.iter().any(|m| m.id == slug)
        })
    {
        return Err(Fault::Unsupported);
    }
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_wire_selection_cannot_install_a_model_or_name_an_executable() {
        let catalog = Catalog::loading();
        let regular = json!({"instanceId":"codex","model":"default"});
        let project = std::path::Path::new("/fixture");
        let choice = selection(&catalog, &regular, "test", project).expect("CLI default");
        assert_eq!(choice.provider, Provider::Codex);
        assert!(choice.backend.is_none() && choice.id.is_none());
        assert_eq!(model(&choice), regular);
        for options in [json!([]), json!({})] {
            let mut selection_with_defaults = regular.clone();
            selection_with_defaults["options"] = options;
            let chosen = selection(&catalog, &selection_with_defaults, "test", project)
                .expect("empty model options");
            assert_eq!(model(&chosen), regular);
        }
        for value in [
            json!({"instanceId":"codex","model":"default","options":{"sandbox":"write"}}),
            json!({"instanceId":"codex","model":"default","options":[{"id":"sandbox","value":"write"}]}),
            json!({"instanceId":"orbitExternal","model":"external"}),
            json!({"instanceId":"codex","model":"--flag"}),
            json!({"instanceId":"claudeAgent","model":"not-in-catalog"}),
        ] {
            assert!(selection(&catalog, &value, "test", project).is_err());
        }
    }
}
