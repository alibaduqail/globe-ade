//! ACP Registry v1. Only display metadata survives decoding.
use crate::environment::project_config::preview_allowed;
use globe_core::readable::visible;
use globe_engine::acp_registry::MAX_BYTES as LIMIT;
use regex::Regex;
use rustix::fs::{Mode, OFlags};
use serde_json::Value;
use std::{collections::HashMap, fs::File, io::Read, path::Path, sync::LazyLock};

pub(super) struct Snapshot {
    pub(super) agents: Vec<Agent>,
    pub(super) skipped: usize,
}

pub(super) struct Agent {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) version: String,
    pub(super) description: String,
    pub(super) authors: String,
    pub(super) license: String,
    pub(super) repository: String,
    pub(super) website: String,
    pub(super) distribution: String,
}

pub(super) fn read(path: &Path) -> Result<Snapshot, &'static str> {
    const INVALID: &str = "Choose a regular registry file up to 1 MiB.";
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let file = File::from(rustix::fs::open(path, flags, Mode::empty()).map_err(|_| INVALID)?);
    let info = file.metadata().map_err(|_| INVALID)?;
    if !info.is_file() || info.len() > LIMIT {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > LIMIT {
        return Err(INVALID);
    }
    parse(&bytes)
}

pub(super) fn online(bytes: &[u8]) -> Result<Snapshot, &'static str> {
    let index = parse(bytes)
        .map_err(|_| "Invalid ACP registry response. Try again or open a local file.")?;
    if index.agents.is_empty() {
        return Err("The online registry has no compatible agents. Try a local file.");
    }
    Ok(index)
}

fn parse(bytes: &[u8]) -> Result<Snapshot, &'static str> {
    const INVALID: &str = "Choose an ACP registry JSON file with a version and an agents list.";
    let index: Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let entries = index["agents"].as_array().ok_or(INVALID)?;
    version(&index["version"]).ok_or(INVALID)?;
    if entries.len() > 512 {
        return Err("Choose an ACP registry with at most 512 agents.");
    }
    let mut counts = HashMap::new();
    for id in entries.iter().filter_map(|row| row["id"].as_str()) {
        *counts.entry(id).or_insert(0) += 1;
    }
    let target = platform();
    let mut agents: Vec<_> = entries
        .iter()
        .filter_map(|row| agent(row, &target))
        .filter(|a| counts.get(a.id.as_str()) == Some(&1))
        .collect();
    agents.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id.clone()));
    Ok(Snapshot {
        skipped: entries.len() - agents.len(),
        agents,
    })
}

fn bounded(value: &Value, max: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|text| text.encode_utf16().count() <= max)
}

fn version(value: &Value) -> Option<&str> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,127}$").expect("registry version")
    });
    value
        .as_str()
        .map(str::trim)
        .filter(|s| VERSION.is_match(s))
}

fn https(value: &Value) -> Option<&str> {
    bounded(value, 2048).filter(|url| url.starts_with("https://") && preview_allowed(url))
}

fn display(text: &str) -> String {
    visible(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn agent(row: &Value, target: &str) -> Option<Agent> {
    static ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,127}$").expect("registry ID"));
    let id = row["id"].as_str().filter(|s| ID.is_match(s))?;
    let name = row["name"].as_str()?.trim();
    if name.is_empty()
        || name.encode_utf16().count() > 160
        || name.chars().any(char::is_control)
        || visible(name) != name
    {
        return None;
    }
    let description = bounded(&row["description"], 1024)?;
    let authors = match row.get("authors") {
        Some(list) => list
            .as_array()
            .filter(|a| a.len() <= 16)?
            .iter()
            .map(|a| bounded(a, 256))
            .collect::<Option<Vec<_>>>()?,
        None => vec![],
    };
    let license = match row.get("license") {
        Some(value) => bounded(value, 128)?,
        None => "",
    };
    let link = |key: &str| match row.get(key) {
        Some(value) => Some(https(value)?.split(['?', '#']).next()?.to_owned()),
        None => Some(String::new()),
    };
    if let Some(icon) = row.get("icon") {
        https(icon)?;
    }
    Some(Agent {
        id: id.to_owned(),
        name: name.to_owned(),
        version: version(&row["version"])?.to_owned(),
        description: display(description),
        authors: display(&authors.join(", ")),
        license: display(license),
        repository: link("repository")?,
        website: link("website")?,
        distribution: distribution(&row["distribution"], target)?,
    })
}

fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let suffix = if cfg!(all(target_os = "linux", target_env = "musl")) {
        "-musl"
    } else {
        ""
    };
    format!("{os}-{}{suffix}", std::env::consts::ARCH)
}

fn valid_options(recipe: &Value) -> bool {
    recipe.get("args").is_none_or(|values| {
        values.as_array().is_some_and(|args| {
            args.len() <= 64 && args.iter().all(|arg| bounded(arg, 1024).is_some())
        })
    }) && recipe.get("env").is_none_or(|values| {
        values.as_object().is_some_and(|env| {
            env.iter()
                .all(|(key, val)| key.encode_utf16().count() <= 256 && bounded(val, 1024).is_some())
        })
    })
}

fn distribution(recipes: &Value, target: &str) -> Option<String> {
    const PIN: &str = r"v?[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?";
    const PACKAGE: &str = r"[A-Za-z0-9][A-Za-z0-9._-]*";
    static NPX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!("^(?:@{PACKAGE}/)?{PACKAGE}@{PIN}$")).expect("npx package")
    });
    static UVX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!("^{PACKAGE}(?:@|==){PIN}$")).expect("uvx package"));
    let mut selected = None;
    if let Some(binary) = recipes.get("binary") {
        for (platform, recipe) in binary.as_object()? {
            https(&recipe["archive"])?;
            bounded(&recipe["cmd"], 1024)?;
            if !valid_options(recipe)
                || recipe.get("sha256").is_some_and(|value| {
                    value
                        .as_str()
                        .is_none_or(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
                })
            {
                return None;
            }
            if platform == target {
                selected = Some(format!("Binary · {target}"));
            }
        }
    }
    for (kind, pattern) in [("npx", &*NPX), ("uvx", &*UVX)] {
        if let Some(recipe) = recipes.get(kind) {
            if !valid_options(recipe) {
                return None;
            }
            let package = bounded(&recipe["package"], 256).filter(|s| pattern.is_match(s))?;
            selected.get_or_insert_with(|| format!("{kind} · {package}"));
        }
    }
    selected
}

impl Snapshot {
    pub(super) fn search(&self, query: &str) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return (0..self.agents.len()).collect();
        }
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut hits = Vec::new();
        for (index, agent) in self.agents.iter().enumerate() {
            let name = agent.name.to_lowercase();
            let id = &agent.id;
            let rank = if *id == query || name == query {
                0
            } else if id.starts_with(&query) || name.starts_with(&query) {
                1
            } else if terms.iter().all(|&term| {
                [id, &name].iter().any(|s| {
                    s.split(|c: char| !c.is_ascii_alphanumeric())
                        .any(|word| word.starts_with(term))
                })
            }) {
                2
            } else if terms
                .iter()
                .all(|&term| id.contains(term) || name.contains(term))
            {
                3
            } else {
                let authors = agent.authors.to_lowercase();
                if terms.iter().all(|&term| authors.contains(term)) {
                    4
                } else {
                    let text =
                        format!("{id} {name} {authors} {}", agent.description.to_lowercase());
                    if !terms.iter().all(|&term| text.contains(term)) {
                        continue;
                    }
                    5
                }
            };
            hits.push((rank, index));
        }
        hits.sort_unstable();
        hits.into_iter().map(|(_, index)| index).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn example(id: &str, distribution: Value) -> Value {
        json!({
            "id": id, "name": "Example Agent", "version": "1.2.3",
            "description": "ACP Registry test agent", "distribution": distribution
        })
    }

    fn snapshot(agents: Vec<Value>) -> Snapshot {
        let data = json!({"version": "1.0.0", "agents": agents});
        parse(&serde_json::to_vec(&data).unwrap()).unwrap()
    }

    #[test]
    fn ranks_compatible_agents_and_keeps_only_public_metadata() {
        // Same search fixture as AcpRegistrySupport.test.ts, independent of installed runners.
        let mut exact = example("codex-acp", json!({"npx":{"package":"@example/acp@1.2.3"}}));
        exact["name"] = json!("Codex");
        exact["authors"] = json!(["OpenAI", "Zed Industries"]);
        exact["license"] = json!("Apache-2.0");
        exact["repository"] = json!("https://example.test/codex/source?token=private#fragment");
        let mut other = example(
            "other-agent",
            json!({"uvx":{"package":"other-agent==1.2.3"}}),
        );
        other["description"] = json!("An adapter for Codex workflows");
        let incompatible = example(
            "other-platform",
            json!({"binary":{
                "unknown-os":{"archive":"https://registry.test/agent.bin","cmd":"agent"}
            }}),
        );
        let registry = snapshot(vec![other, incompatible, exact]);
        let found = |q| {
            registry
                .search(q)
                .into_iter()
                .map(|i| registry.agents[i].id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(found(" Codex "), ["codex-acp", "other-agent"]);
        assert_eq!(found("zed OPENAI"), ["codex-acp"]);
        assert_eq!(found("codex workflows"), ["other-agent"]);
        assert!(found("private").is_empty());
        assert_eq!(registry.skipped, 1);
        let agent = &registry.agents[registry.search("codex")[0]];
        assert_eq!(agent.license, "Apache-2.0");
        assert_eq!(agent.repository, "https://example.test/codex/source");
        assert_eq!(agent.distribution, "npx · @example/acp@1.2.3");
    }

    #[test]
    fn ignores_both_duplicates_and_malformed_or_unsupported_recipes() {
        let pinned = json!({"npx":{"package":"example@1.2.3"}});
        let mut invalid = vec![
            example("duplicate", pinned.clone()),
            example("duplicate", json!({"uvx":{"package":"another@1.2.3"}})),
            example("../example", pinned.clone()),
            example("unknown", json!({"native":{}})),
            example("unpinned", json!({"npx":{"package":"@example/acp@latest"}})),
            example(
                "args",
                json!({"npx":{"package":"example@1.2.3","args":vec!["arg";65]}}),
            ),
            example(
                "env",
                json!({"uvx":{"package":"example@1.2.3","env":{"KEY":false}}}),
            ),
            example(
                "bad-digest",
                json!({"binary":{(platform()):{
                    "archive":"https://registry.test/agent", "cmd":"agent", "sha256":"bad"
                }}}),
            ),
        ];
        for (field, value) in [
            ("version", json!("..")),
            ("name", json!("   ")),
            ("name", json!("x".repeat(161))),
            ("description", json!("x".repeat(1025))),
            ("authors", json!(vec!["author"; 17])),
            ("website", json!("https://user:password@example.test")),
            ("repository", json!("file:///tmp/repo")),
        ] {
            let mut row = example(&format!("invalid-{}", invalid.len()), pinned.clone());
            row[field] = value;
            invalid.push(row);
        }
        invalid.push(example(
            "valid",
            json!({"binary":{(platform()):{
                "archive":"https://registry.test/agent", "cmd":"../untrusted",
                "sha256":"0".repeat(64), "env":{"KEY":"ignored"}, "args":["--ignored"]
            }}}),
        ));
        let registry = snapshot(invalid);
        assert_eq!(registry.agents.len(), 1);
        assert_eq!(registry.agents[0].id, "valid");
        assert_eq!(
            registry.agents[0].distribution,
            format!("Binary · {}", platform())
        );
    }

    #[test]
    fn only_reads_bounded_regular_registry_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("registry.json");
        for data in [
            json!({"agents":[]}),
            json!({"version":"..","agents":[]}),
            json!({"version":"1.0.0","agents":vec![Value::Null;513]}),
        ] {
            std::fs::write(&path, data.to_string()).unwrap();
            assert!(read(&path).is_err());
        }
        let mut data = br#"{"version":"1.0.0","agents":[]}"#.to_vec();
        data.resize(1024 * 1024, b' ');
        std::fs::write(&path, &data).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read(&link).is_err());
        assert!(read(dir.path()).is_err());
        assert!(read(&path).unwrap().agents.is_empty());
        data.push(b' ');
        std::fs::write(&path, data).unwrap();
        assert!(read(&path).is_err());
        std::fs::write(&path, "not JSON private-value").unwrap();
        assert!(matches!(read(&path), Err(message) if !message.contains("private-value")));
    }
}
