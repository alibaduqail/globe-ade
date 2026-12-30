use super::link::Hint;
use globe_engine::{
    accounts::Provider,
    models::{Catalog, Model, State},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Selection {
    pub model: Option<Model>,
    pub exact: bool,
}

pub(super) fn selection(hint: &Hint, catalog: &Catalog) -> Selection {
    let fallback = Selection {
        model: None,
        exact: false,
    };
    let provider = match hint.provider.as_str() {
        "claude" | "claudeagent" => Provider::Claude,
        "codex" => Provider::Codex,
        _ => return fallback,
    };
    // Link fields can select a known catalog entry, never a CLI argument,
    // custom backend or machine-specific ACP installation.
    let Some(group) = catalog
        .groups()
        .iter()
        .find(|g| g.provider == provider && g.state == State::Ready && g.backend.is_none())
    else {
        return fallback;
    };
    let entries = &group.entries;
    let requested = hint.model.as_deref().and_then(|name| {
        entries
            .iter()
            .find(|e| e.id == name)
            .or_else(|| {
                entries.iter().find(|e| {
                    e.id.eq_ignore_ascii_case(name)
                        || e.name.eq_ignore_ascii_case(name)
                        || e.resolved.eq_ignore_ascii_case(name)
                })
            })
            .map(|entry| &entry.id)
    });
    let model = requested
        .or(group.configured.as_ref())
        .or_else(|| entries.first().map(|e| &e.id))
        .map(|id| group.model(id))
        .filter(|model| model.validate().is_ok());
    let exact = model.is_some() && (hint.model.is_none() || requested.is_some());
    Selection { model, exact }
}

pub(super) fn for_copy(model: &Model) -> Option<Hint> {
    if model.backend.is_some() || model.validate().is_err() {
        return None;
    }
    let provider = match model.provider {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        Provider::Acp => return None,
    };
    Some(Hint {
        provider: provider.into(),
        model: model.id.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_available_catalog_model_can_override_the_preferred_model() {
        let catalog = Catalog::sample();
        let pick = |provider: &str, model: Option<&str>| {
            let hint = Hint {
                provider: provider.into(),
                model: model.map(str::to_owned),
            };
            selection(&hint, &catalog)
        };
        let codex = catalog
            .groups()
            .iter()
            .find(|g| g.provider == Provider::Codex)
            .unwrap();
        let first = &codex.entries[0];
        let exact = pick("codex", Some(&first.name));
        assert_eq!(exact.model, Some(codex.model(&first.id)));
        assert!(exact.exact);
        let missing = pick("codex", Some("--unavailable"));
        assert_eq!(missing.model.unwrap().id, codex.configured);
        assert!(!missing.exact);
        assert!(pick("claudeagent", None).exact);
        assert!(pick("unknown", Some("custom")).model.is_none());
        assert!(pick("", Some(&first.id)).model.is_none());
    }
}
