//! Read user-configured model prices and optional offline copies of the T3 rate cache.
use super::Entry;
use crate::accounts::Provider;
use globe_core::usage::Rates;
use serde::Deserialize;
use std::{collections::BTreeMap, fs, io, path::Path};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prices {
    pub models: BTreeMap<String, Rates>,
    pub fetched_at_ms: Option<i64>,
    pub cache_unreadable: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(super) struct Settings {
    usage_price_overrides: BTreeMap<String, Override>,
    usage_model_aliases: BTreeMap<String, String>,
    usage_model_filter: Filter,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Override {
    input_cost_per_million_tokens: f64,
    output_cost_per_million_tokens: f64,
    cache_read_cost_per_million_tokens: Option<f64>,
    cache_write_cost_per_million_tokens: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Filter {
    include: Option<Vec<Selector>>,
    exclude: Vec<Selector>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector {
    provider: Option<String>,
    model: String,
}

fn valid(rate: f64) -> bool {
    rate.is_finite() && rate >= 0. && (rate * u64::MAX as f64 * 4.).is_finite()
}

fn optional(root: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    match fs::read(root.join(name)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Settings {
    pub(super) fn read(root: &Path) -> io::Result<Self> {
        let Some(bytes) = optional(root, "usage-prices.json")? else {
            return Ok(Self::default());
        };
        let settings: Self = serde_json::from_slice(&bytes).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Check usage-prices.json for invalid model prices or filters.",
            )
        })?;
        if settings
            .usage_model_aliases
            .iter()
            .any(|(from, to)| from.trim().is_empty() || to.trim().is_empty())
            || settings.usage_price_overrides.iter().any(|(name, r)| {
                name.trim().is_empty()
                    || !valid(r.input_cost_per_million_tokens)
                    || !valid(r.output_cost_per_million_tokens)
                    || !r.cache_read_cost_per_million_tokens.is_none_or(valid)
                    || !r.cache_write_cost_per_million_tokens.is_none_or(valid)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Model names must be nonempty and prices must be nonnegative.",
            ));
        }
        Ok(settings)
    }

    pub(super) fn include(&self, entry: &mut Entry) -> bool {
        let provider = match entry.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Acp => "acp",
        };
        let matches = |s: &Selector| {
            s.model == entry.model && s.provider.as_deref().is_none_or(|name| name == provider)
        };
        let filter = &self.usage_model_filter;
        if filter
            .include
            .as_ref()
            .is_some_and(|list| !list.iter().any(matches))
            || filter.exclude.iter().any(matches)
        {
            return false;
        }
        if let Some(alias) = self.usage_model_aliases.get(&entry.model) {
            entry.model.clone_from(alias);
        }
        true
    }

    pub(super) fn prices(&self, root: &Path) -> Prices {
        let mut prices = cache(root).unwrap_or_else(|_| Prices {
            cache_unreadable: true,
            ..Prices::default()
        });
        for (model, price) in &self.usage_price_overrides {
            let input = price.input_cost_per_million_tokens;
            prices.models.insert(
                model.clone(),
                Rates {
                    input,
                    output: price.output_cost_per_million_tokens,
                    cache_write: price.cache_write_cost_per_million_tokens.unwrap_or(input),
                    cache_read: Some(price.cache_read_cost_per_million_tokens.unwrap_or(input)),
                },
            );
        }
        prices
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cache {
    fetched_at_ms: i64,
    document: BTreeMap<String, serde_json::Value>,
}

fn cache(root: &Path) -> io::Result<Prices> {
    let Some(bytes) = optional(root, "usage-model-rates.json")? else {
        return Ok(Prices::default());
    };
    let cached: Cache = serde_json::from_slice(&bytes)?;
    let mut models = BTreeMap::new();
    for (name, model) in cached.document {
        let price = |key: &str| {
            model
                .get(key)?
                .as_f64()
                .map(|n| n * 1_000_000.)
                .filter(|n| valid(*n))
        };
        let (Some(input), Some(output)) = (
            price("input_cost_per_token"),
            price("output_cost_per_token"),
        ) else {
            continue;
        };
        let rates = Rates {
            input,
            output,
            cache_read: price("cache_read_input_token_cost"),
            cache_write: price("cache_creation_input_token_cost").unwrap_or(input),
        };
        if let Some(bare) = name
            .strip_prefix("anthropic/")
            .or_else(|| name.strip_prefix("openai/"))
        {
            models.entry(bare.to_owned()).or_insert(rates);
        }
        models.insert(name, rates);
    }
    Ok(Prices {
        models,
        fetched_at_ms: Some(cached.fetched_at_ms),
        cache_unreadable: false,
    })
}
